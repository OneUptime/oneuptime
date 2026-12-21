# Selling self-hosted OneUptime Enterprise on cloud marketplaces

This is the runbook for maintainers and AI agents who list **self-hosted
OneUptime Enterprise** as a Kubernetes application on **AWS Marketplace**
(Amazon EKS), **Microsoft Marketplace** (AKS) and **Google Cloud Marketplace**
(GKE), billed through each marketplace by the user-hour, and who ship new
versions to those listings. Follow the repository's
[AGENTS.md](../../../../../AGENTS.md) as well.

OneUptime Cloud's listings (SaaS, billed in usage units) are a different
product with a different integration: see [RELEASING.md](RELEASING.md). The
two share seller accounts, company facts and listing media, nothing else.
The free Kubernetes agent's Amazon EKS add-on is a third product on AWS, built
and shipped by the same pipeline: see
[The Kubernetes agent as an Amazon EKS add-on](#the-kubernetes-agent-as-an-amazon-eks-add-on).

Buyers read the guide at
[`/docs/installation/cloud-marketplaces`](https://oneuptime.com/docs/installation/cloud-marketplaces)
(`packages/App/FeatureSet/Docs/Content/<lang>/installation/cloud-marketplaces.md`,
in every docs language): installing, billing, licensing, upgrading, settings
and troubleshooting. Change it with the product: every listing links to it.

Where buyers find each listing, as its marketplace links it:

| Marketplace  | Listing                                                                                                         | Seen public |
| ------------ | --------------------------------------------------------------------------------------------------------------- | ----------- |
| AWS          | `https://aws.amazon.com/marketplace/pp/prodview-zbaj5q6cglvdw` (product `prod-5ijwaqpun3coo`)                   | 2026-12-04  |
| Microsoft    | `https://marketplace.microsoft.com/en-us/product/oneupitme.oneuptime-enterprise` (offer `oneuptime-enterprise`) | 2026-10-21  |
| Google Cloud | `https://console.cloud.google.com/marketplace/product/oneuptime-marketplace/oneuptime-enterprise`               | 2026-12-01  |

The website names the public ones (the Resellers page's "Buy through your
cloud marketplace" section, and a line under the self-hosted page's
Enterprise Edition call to action) from
[rust/crates/ou-home/data/home-catalog.json.gz](../../rust/crates/ou-home/data/home-catalog.json.gz),
and says "Coming soon" for the others. When a listing goes public, put its
address in that catalog as well as here, exactly as the marketplace links it.

Written on **17 October 2026**, together with the billing code and the
packaging, before any self-hosted listing existed. Nothing in this guide had
been submitted to any marketplace yet. When you do something below, add it to
[History](#history), and recheck the live state before acting: the portals
change their wording and steps.

## How it works

|                     | AWS Marketplace                                                                                                            | Microsoft Marketplace                                                                         | Google Cloud Marketplace                                                                                                   |
| ------------------- | -------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------- |
| Product             | Container product, Helm chart delivery, on Amazon EKS                                                                      | Azure Container offer with a Kubernetes application plan, on AKS only                         | Kubernetes app (deployer image), on GKE                                                                                    |
| How OneUptime bills | `MeterUsage`, dimension `users`, signed with the pod's IAM role (IRSA)                                                     | A usage event on the custom meter `users`, sent with the cluster extension's managed identity | Service Control `report`, metric `<service name>/users`, with the reporting secret Marketplace creates for each deployment |
| What the buyer does | Creates the service account and its IAM role with the `eksctl` command of the usage instructions, then runs `helm install` | Creates the app in the Azure portal: cluster, name, domain name, protocol                     | Configures the app in the Google Cloud console: cluster, namespace, name, domain name, protocol                            |
| Latest report taken | 6 hours after the hour (OneUptime stops trying at 5)                                                                       | 24 hours (OneUptime stops at 23)                                                              | OneUptime stops at 23 hours                                                                                                |

1. **Counting.** Every 15 minutes, and when it starts, the Enterprise
   Edition's job `EnterpriseMarketplace:ReportUsage`
   ([ee/Server/Marketplace](../../../../../ee/Server/Marketplace)) counts the
   installation's users: everyone with a OneUptime login. Status page
   subscribers and private status page viewers are not users.
2. **Reporting.** Each clock hour is billed once, at the most users any run
   saw during it, with an idempotency key derived from the installation and
   the hour, so an hour is never billed twice even when its report is sent
   again. Each report is claimed in the database before it is sent. Hours in
   which no run happened (the installation was down) are not billed. The
   reporters
   ([ee/Server/Marketplace/Reporters](../../../../../ee/Server/Marketplace/Reporters))
   share the AWS and Google Cloud clients of OneUptime Cloud's own marketplace
   billing
   ([ee/Server/CloudMarketplace](../../../../../ee/Server/CloudMarketplace)),
   so a change to one is a change to both.
3. **Licensing.** A report the marketplace accepts is its word that the buyer
   is subscribed: it licenses every Enterprise feature for 72 hours, with no
   seat limit and no license key
   ([MarketplaceLicense.ts](../../../../../ee/Server/License/MarketplaceLicense.ts)).
   When no report has been accepted for longer than that, the usual 30-day
   grace period runs. An answer that the buyer is **not** subscribed (a
   cancelled or suspended purchase) ends the Enterprise features at once; the
   Community Edition keeps running, and the next accepted report licenses it
   again.
4. **Failures.** A report the marketplace cannot take now (network,
   throttling, an outage) is sent again on the next run. One that was never
   sent and grew too old for the marketplace rides in the next report. One
   that was sent but never answered is not sent again, because the marketplace
   may have billed it, and is logged as possibly not billed. Nothing older than
   30 days is billed.
5. **Nothing in configuration licenses anything.** The settings only say
   which marketplace to report to. An installation that sets them without a
   purchase is refused by the marketplace and gets no license.

**What the marketplace license includes:** every Enterprise feature, for every
user. Terms that only a verified license key carries stay with a key (see
[ee/README.md](../../../../../ee/README.md)): sell those as a private deal with
a key. A license key and a marketplace subscription can live side by side: the
installation runs on whichever of the two is better.

### The settings

The marketplace editions of the chart (built by
[HelmChart/Marketplace/build.py](../../../../../HelmChart/Marketplace/build.py))
set these; nobody types them in by hand. The app and worker pods report; the
telemetry writers only get `ENTERPRISE_MARKETPLACE`, for the license.

| Environment variable                                        | Comes from                                                                                                              |
| ----------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------- |
| `ENTERPRISE_MARKETPLACE`                                    | `enterpriseMarketplace.provider`: `aws`, `azure` or `google-cloud` (build.py sets it per edition)                       |
| `AWS_ROLE_ARN`, `AWS_WEB_IDENTITY_TOKEN_FILE`, `AWS_REGION` | EKS, from the service account's `eks.amazonaws.com/role-arn` annotation (IRSA)                                          |
| `ENTERPRISE_MARKETPLACE_AWS_REGION`                         | `enterpriseMarketplace.aws.region`; only for a pod EKS gives no `AWS_REGION`                                            |
| `ENTERPRISE_MARKETPLACE_AWS_PRODUCT_CODE`                   | Not set by the chart. Picks one of `AWS_SELF_HOSTED_PRODUCT_CODES` if there is ever more than one                       |
| `ENTERPRISE_MARKETPLACE_AZURE_RESOURCE_ID`                  | `global.azure.extension.resourceId`, which Azure fills in at install                                                    |
| `ENTERPRISE_MARKETPLACE_AZURE_PLAN_ID`                      | `global.azure.marketplace.planId`, which Azure fills in                                                                 |
| `ENTERPRISE_MARKETPLACE_AZURE_CLIENT_ID`                    | `global.azure.identity.clientId`, which Azure fills in                                                                  |
| `ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_SERVICE_NAME`          | `enterpriseMarketplace.googleCloud.serviceName` (build.py, from `editions.json`)                                        |
| `ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_CONSUMER_ID`           | Key `consumer-id` of the Secret named by `enterpriseMarketplace.googleCloud.reportingSecret`, which Marketplace creates |
| `ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_ENTITLEMENT_ID`        | Key `entitlement-id` of that Secret                                                                                     |
| `ENTERPRISE_MARKETPLACE_GOOGLE_CLOUD_REPORTING_KEY`         | Key `reporting-key` of that Secret                                                                                      |
| `DISABLE_UPDATE_CHECK`                                      | `updateCheck.disabled`: `true` in every edition (build.py); upgrades come through the marketplace, not GitHub           |
| `DISABLE_INSTANCE_CHECK_IN`                                 | `instanceCheckIn.disabled`: `true` in every edition (build.py); the marketplace knows its buyers and their release      |

The AWS product code is compiled in (`AWS_SELF_HOSTED_PRODUCT_CODES` in
[SelfHostedMarketplaceConfig.ts](../../../../../ee/Server/Marketplace/Reporters/SelfHostedMarketplaceConfig.ts)),
because AWS asks sellers to keep it out of the buyer's hands.

## Pricing

Approved by the maintainer on **17 October 2026**.

- **Unit: the user-hour.** The dimension (AWS), meter (Microsoft) and metric
  (Google) are all `users`.
- **List price: USD 0.10 per user-hour** on all three: about USD 73 per user
  per month (730 hours). No minimum and no other charge; the buyer's cloud
  bills the cluster as usual.
- **One public pay-as-you-go plan** on each marketplace. Discounts, annual
  commitments and enterprise deals are [private offers](#private-offers). A
  starting point for an annual private offer: about 20% off (USD 0.08 per
  user-hour), decided deal by deal.
- **Every installation is billed on its own**: staging and production both
  report their users. Discounts for non-production installations are private
  offers.

|                                            | AWS                                                                            | Microsoft                                                                                                                                                            | Google Cloud                                                                               |
| ------------------------------------------ | ------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------ |
| Marketplace fee                            | 20% on public offers; 3% on private offers under USD 1M (less above)           | 3%                                                                                                                                                                   | 3% (private offers 3%, 2% or 1.5% by size)                                                 |
| OneUptime keeps per user-hour at list      | USD 0.08 (public), 0.097 (private)                                             | USD 0.097                                                                                                                                                            | USD 0.097                                                                                  |
| Counts toward the buyer's cloud commitment | Yes: container products on EKS are "Deployed on AWS" (per the buyer's EDP/PPA) | Only once the offer is Azure IP co-sell eligible: at least USD 100K of Azure-billed sales or consumed revenue over the trailing 12 months, plus technical validation | Yes, as the buyer's agreement allows (at the time of writing, up to 25% of the commitment) |
| Free trial                                 | Not available with custom metering                                             | None                                                                                                                                                                 | Optional; not used                                                                         |
| Notice before a price increase             | 90 days                                                                        | 90 days (a decrease applies the next month)                                                                                                                          | 30 days                                                                                    |

Because of AWS's 20% public fee, enterprise deals on AWS belong in private
offers (3%).

**What cannot change later:** AWS cannot switch a product's pricing model;
Microsoft locks a plan's billing model and its dimensions (ID, display name,
unit) once published; Google has one pricing plan per product. Get the
dimension right the first time: ID `users`, one per product.

## What it costs OneUptime

Besides each marketplace's fee, about USD 5 to 7 a month:

| Cost                       | About                                | Kept down by                                                                                                                        |
| -------------------------- | ------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------- |
| Marketplace fees           | AWS 20% (public) or 3% (private); 3% | Selling to any sizeable buyer on AWS through a private offer, even at the list price                                                |
| Azure Container Registry   | USD 5 a month (Basic)                | A daily `acr purge` task keeps each repository's newest release and any from the last 7 days; Microsoft serves buyers its own copy  |
| Google Artifact Registry   | About USD 1 a month                  | The cleanup policy keeps each image's 3 newest releases, by count, and deletes the rest; Google serves buyers from its own registry |
| AWS Marketplace's registry | Nothing                              | It is AWS Marketplace's account, not ours                                                                                           |
| Reporting usage, CI        | Nothing                              | The metering APIs are free; GitHub Actions is free for a public repository                                                          |
| Test installations         | Nothing                              | We run none: each marketplace's own review installs and tests every version we submit                                               |

Buyers' clusters and their downloads are on the buyers' cloud bills, never on
ours.

The workflow ships once a week, not each of OneUptime's several releases a day:
every version a marketplace takes is a review, an approval, a copy in two of
the registries above, and on Microsoft an upgrade of every buyer's cluster. With
the cleanup counting releases rather than days, each registry holds about 3
releases whatever the pace.

## Who does what

Agents: these are maintainer decisions and company facts. Never guess them,
never type banking or tax details, never accept an agreement, and never press a
final publish / go live / submit button without a maintainer's explicit
go-ahead in chat for that exact step.

| Step                                                                                                    | Who                                                                                                                       |
| ------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------- |
| Seller registration, agreements, tax and bank details, identity verification                            | Maintainer, in their own accounts                                                                                         |
| Signing in: `aws login --profile oneuptime`, `az login`, `gcloud auth login`, the portals               | Maintainer. An agent may then work in that session                                                                        |
| Anything that costs money: the Azure Container Registry, Artifact Registry, any cluster                 | Maintainer approves the cost first                                                                                        |
| Prices, dimensions, private offer terms                                                                 | Maintainer, a go-ahead for each exact change                                                                              |
| Building an edition, running the tests, scanning the images                                             | Agent or maintainer                                                                                                       |
| Copying images and pushing charts and bundles to the marketplace registries                             | The Marketplace Release workflow, every Monday; by hand, an agent or a maintainer, for a release the maintainer has named |
| Approving each publish the workflow makes (**Review deployments** on the run, `marketplace-publish`)    | Maintainer, a required reviewer of that environment                                                                       |
| The one-time CI setup (`ci_setup.py`): it prints each script to read first                              | Agent or maintainer, signed in as the maintainer, once the maintainer approved its costs                                  |
| Filling in and saving portal drafts: listing copy, plans without prices, technical settings             | Agent                                                                                                                     |
| Submitting a version, **Review and publish**, **Go live**, **Update visibility**, **Submit for review** | Maintainer, a go-ahead for each exact action                                                                              |
| Code changes: the AWS product code, `editions.json`, image pins                                         | Agent, through a pull request                                                                                             |

**Company facts** are in [RELEASING.md](RELEASING.md#before-you-start-decisions-and-facts-that-are-the-businesss):
HackerBay, Inc., United States; terms, privacy, sub-processors and support
URLs. The EULA of the self-hosted product is the maintainer's choice: the
marketplace's standard contract, or OneUptime's terms
(`https://oneuptime.com/legal/terms`), which the
[Enterprise license](../../../../../ee/LICENSE) already points to.

## The packaging

Everything lives in [HelmChart/Marketplace](../../../../../HelmChart/Marketplace)
([README](../../../../../HelmChart/Marketplace/README.md)):

| File                       | What it is                                                                                                                                                                                                     |
| -------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `build.py`                 | Builds one edition: `python3 HelmChart/Marketplace/build.py --marketplace aws\|azure\|google-cloud --version X.Y.Z --out DIR`                                                                                  |
| `images.json`              | The images every edition ships, with the third-party versions pinned                                                                                                                                           |
| `editions.json`            | Each marketplace's registry and its own settings                                                                                                                                                               |
| `mirror-images.sh`         | Copies an edition's images into its marketplace's registry (`crane`; `--dry-run` shows the plan), and builds PostgreSQL without gosu for Google (Docker Buildx)                                                |
| `azure/`                   | The CNAB manifest, the Azure portal's create experience and the ARM template                                                                                                                                   |
| `google-cloud/`            | The deployer's Dockerfile, `schema.yaml`, the `Application` resource, the tester, and PostgreSQL's Dockerfile (without gosu)                                                                                   |
| `aws/delivery-option.json` | The Helm delivery option every AWS version gets: title, description, usage instructions, override parameters                                                                                                   |
| `automation/`              | The release automation the workflow runs (`release_plan.py`, `aws_catalog.py`, `partner_center.py`, `google_cloud_release.py`) and the one-time CI setup (`ci_setup.py`), with their unit tests                |
| `aws-eks-addon/`           | The Kubernetes agent's EKS add-on: its delivery option, its images and the configuration schema buyers set (see [The Kubernetes agent as an Amazon EKS add-on](#the-kubernetes-agent-as-an-amazon-eks-add-on)) |

The workflow is [`.github/workflows/marketplace-release.yml`](../../../../../.github/workflows/marketplace-release.yml):
see [Releasing a version](#releasing-a-version).

Every edition is the public chart with every image (OneUptime's, and the
PostgreSQL, ClickHouse and Valkey it bundles) taken from the marketplace's
registry, `enterpriseMarketplace.provider` set, the update check off (buyers
upgrade through the marketplace, which has a release a week, not GitHub's
several a day), the daily check-in with oneuptime.com off (the marketplace
knows its buyers and the release it ships them), no subcharts and no
`helm test` pod. The chart tests'
`marketplace` suite builds and checks all three:

```bash
bash HelmChart/Tests/run.sh marketplace
```

Tools a release needs: Python 3, Helm 3.19 or later, `crane`
(`brew install crane`), the cloud's CLI, Docker on an x86-64 machine for the
Microsoft bundle (Microsoft's packaging tool runs only there), and Docker with
buildx for the Google deployer.

## One-time setup

### What the code needs first

Some values exist only once the portals have created the products. Each goes
into the repository through a pull request, before the first release that
needs it. Record each one in [History](#history).

| Value                                            | Where it comes from                                                                                        | Where it goes                                                                                                                                                                                                                                                                                                          |
| ------------------------------------------------ | ---------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| AWS product code                                 | AWS Marketplace Management Portal, when the container product is created                                   | `AWS_SELF_HOSTED_PRODUCT_CODES` in [SelfHostedMarketplaceConfig.ts](../../../../../ee/Server/Marketplace/Reporters/SelfHostedMarketplaceConfig.ts). It is compiled into the image: a OneUptime release made before this change cannot bill AWS, and says "This build of OneUptime has no AWS Marketplace product code" |
| AWS registry prefix                              | The portal's repository URIs: `709825985650.dkr.ecr.us-east-1.amazonaws.com/<sellerName>`                  | `editions.json`, `aws.registry`                                                                                                                                                                                                                                                                                        |
| Azure registry                                   | The Azure Container Registry you create: `<name>.azurecr.io`                                               | `editions.json`, `azure.registry`                                                                                                                                                                                                                                                                                      |
| Google registry path and Service Control service | The Artifact Registry repository you create; Producer Portal's **Overview** page, **Service name** column  | `editions.json`, `google-cloud.registry` and `google-cloud.serviceName`                                                                                                                                                                                                                                                |
| AWS product ID                                   | `python3 HelmChart/Marketplace/automation/aws_catalog.py find-product` (the Catalog API's entity ID)       | `editions.json`, `aws.productId`                                                                                                                                                                                                                                                                                       |
| Microsoft offer, plan, extension type, bundle    | Partner Center; the bundle's repository is the one `cpa buildbundle` pushes to (check after the first run) | `editions.json`, `azure.offerId`, `planId`, `clusterExtensionType`, `resourceGroup`, `bundleRepository`                                                                                                                                                                                                                |
| Ready                                            | Every value of the edition above is the portal's real one                                                  | `editions.json`, `"ready": true` for that edition. Until then the workflow pushes and submits nothing to that marketplace                                                                                                                                                                                              |

The AWS and Microsoft values in `editions.json` are the real ones, and both
editions are ready. Google Cloud's service name waits for its Producer Portal
product.

### AWS Marketplace: container product

Seller account `176820170339` already sells OneUptime Cloud (SaaS product
`prod-unn56dxklr4mw`). The container product goes in the same account.

1. **Sign in** (maintainer): `aws login --profile oneuptime`, and the
   [AWS Marketplace Management Portal](https://us-east-1.console.aws.amazon.com/partnercentral/home)
   in the browser.
2. **Create the product** (an agent drafts it; the maintainer submits it):
   **Server products > Create server product > Container**. This generates
   the **product ID** and **product code**. In the wizard:
   - Product information: the copy in [Listing content](#listing-content-paste-ready).
   - Pricing: **usage pricing with custom metering**, one dimension: API name
     `users`, display name "Users", description "OneUptime users, billed per
     user for every hour". AWS starts every paid container product at
     **USD 0.01** so that Seller Operations can test it cheaply; the
     maintainer sets **USD 0.10** when requesting public visibility.
   - Offer information: refund policy (draft below), EULA (maintainer),
     availability (every country unless the maintainer says otherwise).
   - Initial repository: `oneuptime` (the chart's repository: `helm push`
     names it after the chart).
   - **Submit** (maintainer) moves the product to **Limited**: visible only to
     the seller account and the allowlist.
3. **Repositories**: with `aws.productId` in `editions.json`,
   `python3 HelmChart/Marketplace/automation/aws_catalog.py add-repositories`
   creates them through the Catalog API: `oneuptime` for the chart, and `app`,
   `nginx`, `probe`, `runner`, `postgres`, `clickhouse-server`, `valkey` (the
   `name`s in `images.json`). In the portal it is **Request changes > Add
   repositories**. Their URIs show the seller prefix AWS generated: put
   `709825985650.dkr.ecr.us-east-1.amazonaws.com/<sellerName>` into
   `editions.json` as `aws.registry`.
4. **The product code into the code** (agent, pull request), then a OneUptime
   release that contains it.
5. **Allowlist** any test AWS accounts other than the seller's own
   (**Request changes > Update allowlist**).

### Microsoft Marketplace: Azure Container offer

OneUptime's Partner Center account and the HackerBay tenant
(`5ecf4811-0b2d-4001-85dc-d2b2663ea202`) already exist for the SaaS offer
`oneuptime-cloud`; use the same ones.

1. **The container registry** (the maintainer approves the cost first: Basic,
   about USD 5 a month). `ci_setup.py azure-registry` creates it in the
   tenant's subscription with what Microsoft needs: its ingestion app may pull
   from it, and `Microsoft.PartnerCenterIngestion` is registered. It also adds
   a daily ACR task (`acr purge`) that keeps each repository's newest
   release, and anything pushed in the last 7 days: Microsoft copies a release
   while it certifies it (up to 2 business days) and serves buyers from its own
   copy, so ours only holds releases on their way through. Basic's flat price
   covers 10 GiB, about three releases. Running the script again
   replaces the task, so a changed rule takes effect. Read the script, then
   run it (`az login` first, as an Owner of the subscription):

   ```bash
   python3 HelmChart/Marketplace/automation/ci_setup.py azure-registry
   python3 HelmChart/Marketplace/automation/ci_setup.py azure-registry --apply
   ```

   The registry is `editions.json`'s `azure.registry`
   (`oneuptimemarketplace.azurecr.io`).

2. **New offer** in Partner Center: **Marketplace offers > New offer > Azure
   Container**. Offer ID `oneuptime-enterprise` (permanent; it shows in URLs),
   alias "OneUptime Enterprise (self-hosted)".
   - **Properties**: categories (monitoring, DevOps: the closest Microsoft
     offers), legal terms (maintainer: the Standard Contract or OneUptime's
     terms).
   - **Offer listing**: the copy and media in
     [Listing content](#listing-content-paste-ready); privacy policy; support
     and engineering contacts (the maintainer supplies names and phone
     numbers).
   - **Preview audience**: the Azure subscription IDs of the testers (up to 10
     by hand).
3. **Plan**: **New plan**, plan ID `enterprise` (permanent), name "OneUptime
   Enterprise".
   - **Pricing and availability**: markets (maintainer); billing model
     **Custom**, one dimension: ID `users`, display name "Users", unit of
     measure "user per hour", price **USD 0.10** (maintainer). Visibility:
     public.
   - **Technical configuration** (after the first `cpa buildbundle`, below):
     **Add CNAB Bundle** and pick the bundle from the registry, and set the
     **cluster extension type name**: `HackerBay.OneUptimeEnterprise`
     (`PublisherName.ApplicationName`, at most 50 characters, unique across
     the account's offers, permanent once the plan reaches Preview).

Custom meters work on AKS only, not on Azure Arc-enabled clusters, and one
offer targets one cluster type: this offer is AKS only (the manifest names no
other). Microsoft copies every image to **its public registry**, readable by
anyone whatever the plan's audience; the Enterprise images are public on
Docker Hub already, so nothing new is exposed.

### Google Cloud Marketplace: Kubernetes app

Google approved this product on 6 November 2026 (its solution validation,
case 77153319) and sent its onboarding email the same day. Producer Portal
has been on since 17 November 2026, a few hours after we answered the Partner
Support Desk case that asked for the project info form and the roles (step
1). **Where it stands** (1 December 2026): **public** since 1 December 2026,
at release `15.0`. All three reviews were approved:
the listing (step 7) on 18 November, the pricing (step 6) and release `15.0`
on the Container images page (step 8) on 20 November, the last after three
validations (step 8 says what the first two found). The usage
verification's evidence (step 9) went to Google's Partner Support Desk (case
77498377) on 24 November, and the product was published the same day with
the maintainer's go-ahead (step 10): Producer Portal showed it **Published
but not visible** until it was made public (step 10). That evening Google
asked on the case for screenshots of the test deployment (every component
green, the cluster's consumption tracking label and the listing's icon) and
for the listing's icon in `application.yaml`. The screenshots went back on
the case the same evening. Release `15.0` was pushed again with the icon
(step 8) and saved at its new digest, which cancelled the Container images
approval. Its validation then failed Google's vulnerability scan on three
findings published after the approval (step 8), and on 25 November Google's
security notice asked for the same three to be fixed in the published
listing by 23 December 2026. The one in nginx was fixed in the release's
own nginx image on 25 November. The other two, one Go CVE in the runner's
and the deployer's kubectl, had no fixed build, and Google raised an
exception for them with its engineering team the same day.
Kubernetes then published kubectl builds with the fixed Go, and the
release's runner and deployer got them on 27 November. On 28 November the
release, saved at the new deployer, passed its validation and went for
review again, and the case was told that the exception is no longer
needed. On 30 November Google answered that it was still waiting on its
engineering team about the exception, so the case was told again, with the
maintainer's go-ahead, that none is needed, and asked for the release's
review, for the listing to be made public once it is published again,
whether the usage verification is done, and how buyers upgrade a console
deployment. Google approved the release on 1 December, and its Partner
Engineer answered on the case that morning: **Publish**, then make the
listing public with one command, once sales lead management, the reports
and Essential Contacts are on (step 10). All of it was done that day with
the maintainer's go-ahead: release `15.0` published again, which put the
fixed deployer, runner and nginx in Marketplace's registry and so answers
the security notice; the listing made public; and OneUptime Cloud's
product, approved the evening before, published and made public the same
way. Since Google approved the release without asking for more evidence,
the test was cleaned up the same day with the maintainer's go-ahead: the
test cluster deleted and the test order cancelled (step 9). **Left**:
Google's answer on the console upgrade path (Known gaps). The
same test billing account holds OneUptime Cloud's
test purchase; since 18.0.0 (29 November), with
[#11472](https://github.com/OneUptime/oneuptime/pull/11472), OneUptime
Cloud ignores this order, so cancelling it leaves that purchase alone
([RELEASING.md](RELEASING.md#google-cloud-marketplace), step 9).
Google's Marketplace Operations team supports the
onboarding for 60 days from its reminder of 9 November (until about 8 January
2027); help after that is not guaranteed. Everything lives in the
`oneuptime-marketplace` project, never in `oneuptime-k8s`. OneUptime Cloud
has its own product there, `oneuptime-cloud`, public since 1 December 2026
([RELEASING.md](RELEASING.md#google-cloud-marketplace)).

1. **Partner account** (maintainer):

   - **Project workspace** (done on 6 November 2026): `oneuptime-marketplace`
     (project number `660319187425`) in the `hackerbay.io` organization
     (`52022142725`), with the roles Google's onboarding email asks for:

     | Principal                                                                      | Roles                                                                                                                                                                                                                                                                      |
     | ------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
     | `group:cloud-commerce-marketplace-onboarding@twosync-src.google.com` (a group) | Editor, Service Management Administrator                                                                                                                                                                                                                                   |
     | `serviceAccount:cloud-commerce-producer@system.gserviceaccount.com`            | Service Config Editor (`roles/servicemanagement.configEditor`)                                                                                                                                                                                                             |
     | `serviceAccount:cloud-commerce-procurement@system.gserviceaccount.com`         | Service Controller, and on each product's service both Service Consumer and Service Controller (`gcloud endpoints services add-iam-policy-binding`; IAM refuses Service Consumer on a project). Without those, Google cancels every order within seconds (step 9)          |
     | `serviceAccount:managed-services@cloud-marketplace.iam.gserviceaccount.com`    | Service Management Administrator                                                                                                                                                                                                                                           |

     Google's setup page
     ([set up your environment](https://docs.cloud.google.com/marketplace/docs/partners/kubernetes/set-up-environment),
     checked on 17 November 2026) asks for two more things, both in place: a
     security contact (Essential Contacts: `support@oneuptime.com`, Security;
     every category since 1 December 2026, step 10) and the Container
     Analysis API. It calls the Service Management
     Administrator role `roles/servicemanagement.serviceAdmin`, which does not
     exist: the role is `roles/servicemanagement.admin`.

   - **Project info form** (done on 11 November 2026; once per partner, from
     the onboarding email): listing type Kubernetes App; seller name
     **HackerBay, Inc.**, which Google shows on the listings and on buyers'
     bills; primary contact the maintainer's address Google already writes
     to; technical staff in the Americas; preferred launch 15 December 2026.
     The form sends no copy of the answers.
   - **Tell Google both are done** (done on 17 November 2026). The onboarding
     email says Google reaches out within 2 business days of the form, which
     reads as if nothing were left to do. It reaches out with a Partner
     Support Desk case (77498377, opened on 11 November) that asks for the
     form and the roles, ends "Let us know once it's done", and turns
     Producer Portal on only after that answer. Unanswered, the case sent
     reminders and was to close by itself on 17 November; a closed case can
     be reopened within 72 hours. Answered that morning, Google turned
     Producer Portal on before noon and sent the next steps on the same case.
   - **Payments profile** (maintainer only: bank and tax details; done on 17
     November 2026) on Producer Portal's **Payments** page: the region and
     currency first, then the legal entity, tax and bank details, with more
     than one billing admin. Nothing can be published without it. Google
     accepted the W-9 the same day, and the **Overview** page marks the
     account verified and the profile complete; the bank account's own
     verification takes two or three days.
   - **Agreements**: the Marketplace Vendor Agreement, accepted on 30 October
     2026, as Producer Portal's **Settings** (organization `hackerbay.io`)
     and Partner Hub both say. On 17 November the **Overview** page still
     listed it as required: that card lags. Creating a product asks to
     confirm that it meets Google's listing requirements.

2. **The product type is Kubernetes, not Terraform Kubernetes app**, and it
   cannot be changed once the product exists. Producer Portal offers both,
   but only the classic, deployer-based type bills a metric of the seller's
   own (`users`, with the reporting secret and Service Control): a Terraform
   Kubernetes app is priced only by the vCPU, memory, GPU and TPU its pods
   are given, metered from a pod annotation
   ([pricing](https://docs.cloud.google.com/marketplace/docs/partners/terraform-kubernetes/select-pricing)).
   Google's docs (checked on 11 November 2026) do not call the deployer type
   deprecated, but it gets less upkeep: its pages still speak of Container
   Registry, which has shut down, and Google archived its example app in
   April 2026. Producer Portal answered two of the three questions this guide
   meant to ask the Partner Engineer (17 November 2026): it offers the
   classic type ("Kubernetes App") to new products, and its Container images
   page takes a deployer in **Artifact Registry `us-docker.pkg.dev`**, the
   repository in the path. Customer-tenant consumption tracking applies to it
   too: Producer Portal's **Overview** lists the product's label,
   `goog-partner-solution=isol_plb32_001kf00001id1wxiar_kitw4d6nq4zmkxjfloixzbcne5jodjnp`.
   How a deployer-based app applies it, Google's requirements do not say:
   they ask it of every product deployed into customers' projects, but
   describe it for Kubernetes only on the Terraform type's pages. Google's
   Partner Support Desk asked for it on the usage verification's test
   cluster, as a label on the cluster (case 77498377, 20 November 2026;
   step 9), and said nothing of buyers' clusters.
3. **Access for Google**: the roles of step 1 (Editor includes the
   `roles/viewer` an older version of this guide asked for), and whatever
   else Producer Portal's technical integration page asks for.
4. **The registry** (the maintainer approves the cost: Artifact Registry
   storage, about a dollar a month). `ci_setup.py google` creates it, with a
   cleanup policy that keeps each image's 3 newest releases and deletes the
   rest once they are a day old (Google serves buyers from its own copy), and
   the workflow's sign-in (below). By hand:

   ```bash
   gcloud services enable artifactregistry.googleapis.com servicecontrol.googleapis.com servicemanagement.googleapis.com --project=oneuptime-marketplace
   gcloud artifacts repositories create oneuptime --repository-format=docker --location=us --project=oneuptime-marketplace
   ```

   The app's path is `us-docker.pkg.dev/oneuptime-marketplace/oneuptime/oneuptime-enterprise`
   (`editions.json`, `google-cloud.registry`): the primary image at that path,
   every other image beneath it, and the deployer at `.../deployer`.

5. **Create the product** (done on 17 November 2026) in Producer Portal:
   **Add product > Kubernetes App**, product name "OneUptime Enterprise" (the
   maintainer's rule: never "self-hosted"), product ID `oneuptime-enterprise`
   (it names the service and cannot change; buyers do not see it). Its service
   name is
   `oneuptime-enterprise.endpoints.oneuptime-marketplace.cloud.goog`, as
   `editions.json` has it (`google-cloud.serviceName`), and the listing's
   address is
   `https://console.cloud.google.com/marketplace/product/oneuptime-marketplace/oneuptime-enterprise`.
6. **Pricing** (submitted for review on 17 November 2026 with the
   maintainer's go-ahead): plan ID `enterprise`, "OneUptime Enterprise",
   usage-based, one metric: ID `users`, display name "Users", reporting and
   display unit
   **hour**, whole numbers, **USD 0.10** per hour. No free trial. OneUptime
   reports each hour's users as a whole number of user-hours, so the unit is
   the hour; a `count` would bill the same and read worse on the listing.
   The service's configuration has the metric as OneUptime reports it:
   `oneuptime-enterprise.endpoints.oneuptime-marketplace.cloud.goog/users`,
   `DELTA`, `INT64`, unit `h` (`gcloud endpoints configs describe`).
   - **Features**: a pricing description, like the listing's.
   - **Tax Category** (maintainer): Google saves the answers only once every
     question shown has one. It asked five, and the maintainer answered No to
     each: is the product primarily downloaded or installed on a local
     device; will users have the right to exercise any material copyright,
     trademark or other intangible property rights to use it; does it
     primarily aggregate and classify data; does it provide network security,
     a firewall or cloud data storage; does it primarily provide data mining
     and database analysis. No Tax withholding tab appeared.
   - **Terms & Policies**: EULA `https://oneuptime.com/legal/terms`, the
     maintainer's choice, as on Microsoft. Google's policy: plans are billed
     for one day at least.
   - **Submit** (maintainer): the button shows only after **Next** on the
     **Terms & Policies** tab, and a dialog asks again. As that dialog says,
     pricing cannot change once submitted, the review takes up to 14 days,
     and a published price waits 30 days for an update.
7. **Listing** (submitted for review on 17 November 2026 with the
   maintainer's go-ahead; Google's page says the review takes 2.5 days): the
   copy in [Listing content](#listing-content-paste-ready), one line per paragraph
   and per bullet (the portal keeps line breaks); "link to more product info"
   `/docs/en/self-hosted/enterprise`; categories Monitoring and DevOps, as on
   Microsoft; documentation links to `/docs/en/installation/cloud-marketplaces`
   and `/docs/en/self-hosted/enterprise`; the support description and
   `https://oneuptime.com/support`; search metadata and keywords. The
   **product image** must be a PNG with a transparent background, square or
   horizontal, 130 to 512 px a side, at most 256 kB. The PNGs in
   `packages/Home/Static/img/OneUptimePNG/` all have solid backgrounds, so
   render `packages/Common/Server/Static/Brand/oneuptime-logo.svg` centered on
   a transparent 512x512 page with Chrome's headless mode
   (`--headless=new --default-background-color=00000000 --window-size=512,512 --screenshot`).
   The maintainer uploaded it on 17 November. The field shows no file after a
   reload, but **Full preview** shows the logo; a black background would
   break the rule. The same image, rendered the same way, is
   `HelmChart/Marketplace/google-cloud/logo.png`, the app's icon (step 8). **Submit** is at the bottom of the **Product metadata**
   tab, and changing a field while the review runs cancels it.
8. **Container images** (the first release saved on 17 November 2026): the
   deployer's path,
   `us-docker.pkg.dev/oneuptime-marketplace/oneuptime/oneuptime-enterprise/deployer`.
   Producer Portal reads the releases from it, so it answers "Image not
   found" until the first push (a malformed path gets a format error
   instead). **Specify Releases** then lists each track the deployer is
   tagged with, and its digest: pick the track as the **Display Tag**, fill
   in the release as [Listing content](#listing-content-paste-ready) has it,
   choose the **Default Release**, and **Save and Validate**. Google's
   validation extracts the app's schema, then runs a test deployment and
   scans the images for vulnerabilities, in up to 2 hours. Its review takes
   two weeks or more: submit it as early as you can once the validation
   passes (**Submit**, on the same page; the maintainer's go-ahead), with the
   [user guide](../../../../../HelmChart/Marketplace/google-cloud/README.md)
   in the public repository.

   A failed validation's **View details** has Google's report: what the
   scan found, image by image, and which test failed, but not the deployer's
   logs. The deployer is open source
   ([marketplace-k8s-app-tools](https://github.com/GoogleCloudPlatform/marketplace-k8s-app-tools),
   `deployer_helm`): it hands Helm every property of `schema.yaml` as a
   value, the app's name and namespace among them; it refuses an
   `Application` without the `marketplace.cloud.google.com/deploy-info`
   annotation; and in a verification run it lays the tester's files over
   the chart's. The first validation (17 November 2026) failed on all three,
   and its scan on `gosu` in the official PostgreSQL image (built with Go
   1.24.6, as every `gosu` release is). The edition now passes the two
   values, carries the annotation, ships the tester as a template alone, in
   the app's image, and builds PostgreSQL without `gosu`
   (`GOOGLE_CLOUD_BUILT_IMAGES` in `build.py`); the chart suite's
   marketplace checks hold it to all four.

   The second validation (the same evening) flagged no image, and the
   deployer installed OneUptime on all three clusters, but the test failed.
   Google's report names only the deployer job; reading what the tester
   asked for shows why. The tester reached OneUptime by the nginx Service's
   name, which OneUptime takes for a status page's custom domain (any host
   but its own, `localhost` and `ingress`): with no status page there, the
   dashboard answered 404. The tester now asks by the deployment's own
   host (the **Domain name** buyers fill in, `localhost` in Google's test).

   The third validation (18 November, with that fix) passed within 36
   minutes, and the Container images review was submitted that morning.
   Changing a release while the review runs cancels it, as the page says:
   a newer version waits for the approval.

   The listing's icon goes on the app too (Google's Partner Support Desk,
   case 77498377, 24 November 2026, after the product was published): the
   console shows it with the app under **Kubernetes Engine > Applications**.
   The `Application` carries it as Google's own apps do, in the
   `kubernetes-engine.cloud.google.com/icon` annotation, a data URI of the
   chart's `logo.png`, which `build.py` copies from `google-cloud/logo.png`.
   Release 15.0 shipped without it. On 24 November its deployer was pushed
   again with the icon, by hand (a OneUptime release was in flight, and
   `PrioritizeReleaseRuns.sh` cancels every other workflow run until it is
   out), at `sha256:46c27f860ab1`. It differs from the published one only by
   the icon and its base: that day Google moved `deployer_helm` from 13.0.17,
   which the earlier pushes used, to 13.0.18, and tagged 13.0.17
   `deprecated-public-image-13.0.17`. The screenshots Google asked for came
   from the test deployment (step 9), whose `Application` got the same
   annotation with `kubectl annotate`.

   That release's new validation failed the vulnerability scan on three
   CVEs, all published after its approval of 20 November. Google's scan
   checks every image again, not just the changed one.

   - **CVE-2026-97040** (Go standard library 1.26.10, fixed in 1.26.11) in
     the deployer. It comes from the kubectl in Google's own
     `deployer_helm`: 13.0.18, the newest, ships kubectl v1.37.2, built with
     Go 1.26.10 (its Helm, built with a newer Go, is not flagged). The
     deployer now puts v1.37.3, built with Go 1.26.11, in its place
     ([#11336](https://github.com/OneUptime/oneuptime/pull/11336)), and
     release 15.0's deployer got the same by hand on 27 November, from
     `sha256:46c27f860ab1` to `sha256:4799a031bfeb`.
   - **The same CVE** in the runner image's kubectl v1.36.6. Kubernetes'
     newest releases (1.36.6 and 1.37.2) were both built with Go 1.26.10, so
     there was no fixed kubectl yet
     ([#11042](https://github.com/OneUptime/oneuptime/issues/11042)). The
     image now pins v1.36.7, built with Go 1.26.11, which Kubernetes
     published on 25 November
     ([#11350](https://github.com/OneUptime/oneuptime/pull/11350)), and
     release 15.0's runner got it by hand on 27 November, from
     `sha256:fd491c217a66` to `sha256:b4f69645d98c`.
   - **CVE-2026-97205** in nginx 1.30.5 (fixed in 1.30.6). The releases from
     17.1.0 on run nginx 1.30.7, and release 15.0's own nginx image got it on
     25 November: a layer over the released image, pushed by hand over its
     tags, from `sha256:7f416a6eaa9e` to `sha256:7d165e022ade`
     ([Releasing a version](#google-cloud-marketplace) says how). **Retry**
     on the failed validation then ran it again, and its report no longer
     names nginx.

   Google's report (**View details** under the failed step) names each
   image, package and fixed version. Asked on case 77498377 that evening
   whether a Go 1.26.11 `deployer_helm` is coming, and how to proceed.
   Google offered to request an exception for the blocking CVEs and asked
   for the list, which went back on 25 November: CVE-2026-97040 in the
   deployer and in the runner, each with its image's digest, and the nginx
   one fixed. A follow-up the same day gave the rerun's operation
   (`15730a2a5351c280`), whose report lists only those two. Google raised
   the exception with its engineering team that day. It was not needed:
   once both images had a kubectl built with Go 1.26.11, release 15.0 was
   saved at the new deployer on 28 November, its validation passed, and it
   was submitted for review with the maintainer's go-ahead. The case was
   told the same morning, with each image's old and new digest.

   **Google's security notice** (25 November 2026, "[Action required] Fix
   security vulnerability in Marketplace listing by 2026-12-23", by email to
   OneUptime's support address) names the same three findings in the
   published images, Marketplace's copies under
   `gcr.io/cloud-marketplace/oneuptime-marketplace/oneuptime-enterprise`:
   the deployer at `sha256:43774306fe8c`, the runner at
   `sha256:fd491c217a66` and nginx at `sha256:7f416a6eaa9e`. Images that fix
   them must be resubmitted by 23 December 2026, or the listing may be
   removed. Publishing release 15.0 again (step 10) replaces all three.

9. **Usage verification** (before **Publish**; Google's Partner Support
   Desk, case 77498377): Google checks that the hours the app reports reach
   its billing. Its answers (20 November 2026): reporting straight to
   Service Control with the reporting secret is accepted (the UBB agent is
   recommended, not required); each hour's `DELTA` report needs its own
   `operationId` (ours is the hour's idempotency key, the same on every
   retry); and every image carries the service annotation. Its guide,
   "Manual Billing Verification for K8s Apps" (a PDF on the case), and its
   emails ask for the following, all in place since 20 November 2026:

   - **A test billing account**: Producer Portal's **Test Billing Accounts**
     page lists the billing account the test buys with. Google discounts its
     charges for our products in full; the cluster's own costs stay.
   - **Cloud Billing's export to BigQuery** for that account (Billing >
     **Billing export** > **Standard usage cost**), into the dataset
     `oneuptime-marketplace:billing_export` (US). It covers every project on
     the account, and usage reaches it about 6 hours later.
   - **Producer Portal's reports in BigQuery** (**Reports** > **BigQuery
     export** > **Enable Export**): the dataset `marketplace_report`, with
     the Incremental Insights and Detailed Disbursement reports, filled
     within 24 hours. Google stores it free; queries are charged.
   - **A test cluster** in `oneuptime-marketplace`, with the product's label
     on the cluster (about USD 10 a day: delete it once Google is done):

     ```bash
     gcloud container clusters create oneuptime-marketplace-test --project=oneuptime-marketplace \
       --zone=us-central1-a --num-nodes=3 --machine-type=e2-standard-4 --release-channel=regular \
       --labels=goog-partner-solution=isol_plb32_001kf00001id1wxiar_kitw4d6nq4zmkxjfloixzbcne5jodjnp
     ```

     Deleted on 1 December 2026, once Google had approved the release:
     first the deployment's namespace, so that Kubernetes deletes the
     `oneuptime-nginx` load balancer and the PostgreSQL and ClickHouse
     volumes' disks (a cluster deleted with them in place can leave them
     behind, still billed), then the cluster. Afterwards the project
     had no cluster, disk, forwarding rule or target pool left:

     ```bash
     export KUBECONFIG="$(mktemp)"   # leaves your own kubectl context alone
     gcloud container clusters get-credentials oneuptime-marketplace-test \
       --zone=us-central1-a --project=oneuptime-marketplace
     kubectl delete namespace oneuptime --wait=true --timeout=8m
     gcloud container clusters delete oneuptime-marketplace-test \
       --zone=us-central1-a --project=oneuptime-marketplace --quiet
     ```

   - **The order and the deployment**, from Producer Portal's **Full
     preview**: buy the `enterprise` plan with the test billing account, then
     deploy onto the test cluster. Google cancelled the first three orders
     within seconds ("has rejected your subscription"), until its
     procurement account had both roles on the product's service (step 1's
     table):

     ```bash
     SVC=oneuptime-enterprise.endpoints.oneuptime-marketplace.cloud.goog
     for ROLE in roles/servicemanagement.serviceConsumer roles/servicemanagement.serviceController; do
       gcloud endpoints services add-iam-policy-binding "$SVC" \
         --member=serviceAccount:cloud-commerce-procurement@system.gserviceaccount.com --role="$ROLE"
     done
     ```

     The preview's deployer then could not start: the preview has it pull
     from `gcr.io/oneuptime-marketplace/oneuptime/oneuptime-enterprise`,
     where we have no images. The test was pointed at ours:
     `__image_repo_prefix__` in the Secret `oneuptime-deployer-config` set
     to step 4's path, and the deployer Job created again with
     `.../deployer:15.0.0`. That path is the preview's alone (Google, 23
     November 2026): published deployments pull from the repository
     Producer Portal names, which **Publish** copies into Marketplace's own
     registry (step 10), so nothing goes under `gcr.io`.

     The order, `2bcd6e6e-74e6-4237-afd0-ecb686ff874c`, was cancelled on 1
     December 2026 with the maintainer's go-ahead, the way OneUptime Cloud's
     was ([RELEASING.md](RELEASING.md#google-cloud-marketplace), step 9):
     **Marketplace** > **Your orders**, the test billing account
     (`01C9BF-853BB8-B518E5`, "Cloud Billing"), the order's menu > **Cancel
     order**, and its number typed to confirm. It shows **Canceled** at
     once, and the account has no active order left. Another test needs a
     new order and a new cluster.
   - **Hours to bill**: a new installation has no users, so it reports 0
     user-hours until the first one signs up. The test's admin signed up
     with `POST /identity/signup`, through `kubectl port-forward` to the
     nginx Service. Its first report was accepted at 23:00 UTC on 20
     November: 0 user-hours, for the hour before the sign-up.
   - **The evidence**, sent on the case once the reports hold a day of
     usage: the app's `OneUptime Enterprise marketplace billing` lines (what
     was pushed); the billing export's rows for the order's consumer project
     (the reporting secret's `consumer-id`, without `project:`), from the
     guide's query on the `gcp_billing_export_v1_*` table; and the
     Incremental Insights rows. The pushed lines come from Cloud Logging,
     which keeps them after the pod's own log has rotated:

     ```bash
     gcloud logging read 'resource.type="k8s_container" AND resource.labels.cluster_name="oneuptime-marketplace-test" AND "OneUptime Enterprise marketplace billing"' \
       --project=oneuptime-marketplace --order=asc --limit=1000 --format=json
     ```

     Sent on 24 November 2026 as CSV files, with a table of the three side
     by side per day: 85 hourly reports from 22:00 UTC on 20 November, all
     accepted, with no gap or repeat, 84 user-hours in all. The reports lag
     the hours: the billing export by about 6 hours, Incremental Insights by
     about 2 days. Incremental Insights' `date` is a Pacific day (its first,
     20 November, held 9 hours, from 23:00 UTC), so compare per Pacific day:
     on each day both reports held, the hours pushed, billed and reported
     matched. The billing export counts a user-hour as 3600 seconds
     (`usage.amount`; 1 hour in `usage.amount_in_pricing_units`) at USD 0.10,
     with a credit of the same amount; Incremental Insights puts the same
     charges under `trial_use`, with nothing in `due_vendor`.

10. **Publish** (the maintainer's go-ahead; done on 24 November and again on
    1 December 2026): the **Publish** button at the foot of the product's
    **Overview**. Google's dialog says the product is published, that its
    visibility is its service configuration's, and to ask Google's Partner
    Engineer to make it public. Until then the product page reads
    **Published (date) but not visible**, the date that of the latest
    approval rather than of the click (11/21/26 on 24 November, 12/1/26 on
    1 December), and the products list still says **Ready to publish**. The
    click copied release `15.0` into `marketplace.gcr.io/oneuptime-marketplace/oneuptime-enterprise`
    (the app, tagged `15.0` and `15.0.0`, with `deployer`, `nginx`, `probe`,
    `runner`, `postgres`, `clickhouse-server` and `valkey` under it) within
    a minute, at the digests in Artifact Registry. On 1 December
    Marketplace's copies were already at the fixed deployer
    (`sha256:4799a031bfeb`), runner (`sha256:b4f69645d98c`) and nginx
    (`sha256:7d165e022ade`) before the click, and stayed there.

    A published product stays editable. Changing a section cancels its
    approval, and the new review must be approved before **Publish** again
    (Google's "Updating an existing version" says the same). The release
    pushed again with the icon (step 8) went this way on 24 November 2026.

    **Going public** (done on 1 December 2026, with the maintainer's
    go-ahead). Google's Partner Engineer had us do it ourselves (case
    77498377, 1 December 2026): after **Publish**, let everyone consume the
    product's service, from an account that owns or edits the project and
    administers Service Management. Google's email put the role in curly
    quotes, which the shell refuses:

    ```bash
    gcloud endpoints services add-iam-policy-binding \
      oneuptime-enterprise.endpoints.oneuptime-marketplace.cloud.goog \
      --member=allUsers --role=roles/servicemanagement.serviceConsumer
    ```

    It took effect at once: an account with no role in the project then saw
    the listing, with **Purchase** and **Contact Sales**, and Marketplace's
    search found it. The Partner Engineer asked for three settings before
    going public, all in place that day:

    - **Sales lead management** (Producer Portal, **Sales lead
      management**): the sales contact `sales@oneuptime.com`, the privacy
      policy `https://oneuptime.com/legal/privacy` and Google's consent box.
      It adds **Contact Sales** to every published product, OneUptime
      Cloud's too, and sends each request to the sales contact.
    - **Reports**: step 9's BigQuery export (`marketplace_report`) is one of
      the ways Google's
      [set up reports](https://docs.cloud.google.com/marketplace/docs/partners/reports/set-up-reports)
      offers.
    - **Essential Contacts**: `support@oneuptime.com` on the project, every
      category (it had Security only); Google sends report notices to
      Billing.

### The release workflow: one-time setup

The Marketplace Release workflow signs in to every cloud with GitHub's OIDC
token, so the repository holds no secret. `ci_setup.py` prints each script
first; read it, then run it with `--apply`, signed in as the maintainer. Each
script is safe to run again, and prints the repository variables to set.

1. **AWS** (`aws login --profile oneuptime`; needs `aws.productId` and
   `aws.registry`): `ci_setup.py aws`. A role that only the workflow's two
   environments can assume, which may push to this product's repositories and
   add versions (`AddDeliveryOptions`) to this product, and nothing else.
2. **Microsoft** (`az login`): `ci_setup.py azure-registry` (above), then
   `ci_setup.py azure`: an Entra app with federated credentials for the two
   environments and AcrPush on the registry. Then, by hand, once: in Partner
   Center, **Account settings > User management > Microsoft Entra
   applications**, add that app with the **Manager** role, so it can update
   and publish the offer.
3. **Google** (`gcloud auth login`): `ci_setup.py google`: the registry with
   its cleanup policy, a service account that can write to it, and Workload
   Identity Federation that trusts only this repository's two environments.
4. **GitHub** (`gh auth login`, as a repository admin):

   ```bash
   python3 HelmChart/Marketplace/automation/ci_setup.py github --reviewer <your login> \
     --set MARKETPLACE_RELEASE_AWS_ROLE_ARN=... --set MARKETPLACE_RELEASE_AZURE_CLIENT_ID=... (each variable printed above)
   ```

   It creates the `marketplace-push` environment (main only) and the
   `marketplace-publish` environment (main only, and every job waits for a
   reviewer), and sets the variables. Add `--enable` to set
   `MARKETPLACE_RELEASES=enabled` once a dry run has passed: the workflow
   then ships the newest release every Monday.

5. **Each edition**: set `"ready": true` in `editions.json` once its values
   are real.
6. **Try it**: run **Marketplace Release** by hand (Actions > Marketplace
   Release > Run workflow). It is a dry run unless you untick `dry_run`.

## Releasing a version

Ship the same OneUptime release to all three listings.

### With the Marketplace Release workflow

Every Monday at 09:00 UTC, once `MARKETPLACE_RELEASES` is `enabled`,
[the workflow](../../../../../.github/workflows/marketplace-release.yml) ships
the newest release (the newest `#.#.#` tag, which GitHub cuts only once the
release's images are all published), doing everything below for each ready
marketplace:

1. **Tests** the marketplace chart suite on the chart as it was released.
2. **Asks each marketplace whether it has the release already**: AWS for the
   product's versions, Partner Center for the bundle the preview names,
   Artifact Registry for the deployer. One that has it is left alone: nothing
   is pushed, and its publishing job neither runs nor asks for an approval. So
   a week with no new release ships nothing, and running the workflow again
   ships nothing twice.
3. **Pushes**, with no approval (pushing publishes nothing): each edition's
   images, then the chart to AWS Marketplace's registry, the bundle (built
   with Microsoft's `cpa`) to our Azure registry, and the deployer to
   Artifact Registry. What an earlier run pushed (its publishing did not go
   through) is used again: AWS images and chart, and Microsoft's bundle, are
   not pushed twice.
4. **Waits for a maintainer** to approve the publishing jobs (**Review
   deployments** on the run), then:
   - **AWS**: adds the version (Catalog API, `AddDeliveryOptions`, with the
     GitHub release's notes) and follows AWS's scan; the version is public
     once AWS applies it.
   - **Microsoft**: adds the new bundle to the plan's technical
     configuration, beside every bundle the offer has published (see
     [Microsoft Marketplace](#microsoft-marketplace)), and publishes the offer
     to **preview** (Product Ingestion API).
   - **Google**: Google has no API for this step. The run's summary says
     what to add in Producer Portal: the deployer, its digest and its track.
5. **Microsoft goes live by hand**: once the preview has passed Microsoft's
   checks (its certification installs and tests the bundle; we run no test
   installation of our own, which would cost money), run the workflow with
   **action: azure-go-live**; after its approval it publishes the newest
   succeeded preview to live, and AKS then upgrades buyers' clusters to it.

Run it by hand for a release that should not wait for Monday (an urgent
fix), one marketplace, an older release, or a dry run (**version**,
**marketplaces**, **dry_run**; an empty version is the newest release). A real
run ships only a released version (one with its tag). A dry run builds and
checks everything and keeps what a real run would send (the AWS change set,
the Partner Center request) as the run's artifacts.

The steps below are what the workflow runs, and how to do them by hand.

### Before every release

1. **The release exists**: OneUptime publishes the Enterprise images as
   `oneuptime/<image>:enterprise-<version>` on Docker Hub. Check with
   `crane manifest docker.io/oneuptime/app:enterprise-X.Y.Z`. For AWS, the
   release must contain the product code (above).
2. **The third-party pins** in `images.json` (PostgreSQL, ClickHouse,
   Valkey): move each to the newest patch of the same line, and keep
   PostgreSQL on the major version `docker-compose.base.yml` runs. Every
   marketplace scans every layer: AWS blocks critical vulnerabilities that can
   be exploited remotely, Microsoft blocks CVSS 7 and above.
3. **The tests**: `bash HelmChart/Tests/run.sh marketplace` passes.
4. **A scan of your own** before submitting, so a finding does not cost a
   review round:

   ```bash
   trivy image --severity HIGH,CRITICAL --ignore-unfixed docker.io/oneuptime/app:enterprise-X.Y.Z
   ```

   for every source in `images.json`.

### AWS Marketplace

```bash
VERSION=X.Y.Z
OUT="$(mktemp -d)/oneuptime-aws"
python3 HelmChart/Marketplace/build.py --marketplace aws --version "$VERSION" --out "$OUT"

REGISTRY=709825985650.dkr.ecr.us-east-1.amazonaws.com
aws ecr get-login-password --region us-east-1 --profile oneuptime | crane auth login "$REGISTRY" -u AWS --password-stdin
aws ecr get-login-password --region us-east-1 --profile oneuptime | helm registry login "$REGISTRY" --username AWS --password-stdin

HelmChart/Marketplace/mirror-images.sh "$OUT/images.json"
helm package "$OUT/oneuptime" --destination "$OUT"
helm push "$OUT/oneuptime-$VERSION.tgz" "oci://$REGISTRY/<sellerName>"
```

The mirror keeps only `linux/amd64` and `linux/arm64` of each image
(`crane index filter`): AWS refuses images with layers of architectures it
does not run, which includes the build attestations Docker Hub images carry
and the official images' other platforms. The portal's **View push commands**
on each repository shows the login commands. Then **Request changes > Add new
version**:

- **Version title** `X.Y.Z`; **release notes**: the GitHub release's words
  with one link, to the release itself (`release_notes_for` in
  `aws_catalog.py`; the workflow sends them so). AWS's review opens every link
  in every version's notes, and GitHub answers a commit's page with 502 now
  and then: one of the 93 commit links 18.0.0 first had was the broken link
  AWS's review found (case 00966062).
- One **Helm chart** delivery option:
  - **Helm chart**: `709825985650.dkr.ecr.us-east-1.amazonaws.com/<sellerName>/oneuptime:X.Y.Z`.
  - **Container images**: every `target` in `$OUT/images.json`.
  - **Delivery option title**, description and **usage instructions**: as
    `HelmChart/Marketplace/aws/delivery-option.json` has them (the workflow
    sends that file).
  - **Supported services**: Amazon EKS.
  - **Helm release name** `oneuptime`; **Helm installation namespace**
    `oneuptime`; **Kubernetes service account name** left empty.
  - **Override parameters**: `host` (default `localhost`), `httpProtocol`
    (default `http`), and `serviceAccount.name` with the default
    `${AWSMP_SERVICE_ACCOUNT}`. The chart runs OneUptime's app, workers and
    migrate Job as this one, and reports usage with its IAM role; it creates
    no service account for them. It creates two of its own, with no IAM
    role: `oneuptime-clickhouse`, which the bundled ClickHouse runs as, and
    `oneuptime-doctor`, with a Role that reads the release's namespace, which
    the scheduled doctor's CronJob runs as (`doctor.schedule`).
    AWS's launch page shows the parameter as
    `<ENTER_SERVICE_ACCOUNT_NAME_HERE>`, and the
    `eksctl create iamserviceaccount` of its **General launch instructions**
    attaches a role the buyer already has (`--attach-role-arn`) and names no
    policy. So the usage instructions give the command that creates the
    `oneuptime` service account with a role that has
    `AWSMarketplaceMeteringFullAccess` (`AWSMarketplaceMeteringRegisterUsage`
    allows only `RegisterUsage`; OneUptime calls `MeterUsage`), and have the
    buyer set `serviceAccount.name=oneuptime`.
- **Submit**: AWS scans the images and the new version appears to the
  allowlist. A version that is not public yet can still be edited.

**Testing is AWS's**: AWS scans every version, and Seller Operations installs
and tests the product before it goes public. We run no test installation of
our own: it would cost money, and the review covers it. Once buyers run it,
AWS shows metering in the seller reports a day or two later.

**Go public** (first release only): the maintainer sets the price to USD 0.10
and submits the product for review; Seller Operations reviews it against
AWS's container policies. Settle
[the policy questions](#policy-questions-to-settle-before-submitting) with
them first. Usage instructions must not tell buyers to edit anything but
`values.yaml` or to add `--set` flags: the delivery option's override
parameters are how buyers set the domain name and the service account.

In AWS Partner Central, where the Management Portal now sends sellers
(checked on 3 December 2026), the steps are:

1. **Procurement > Public offer > Update > Update pricing terms**: `users`
   at USD 0.10. Publish asks for no price, so set it first.
2. The product's **Complete your listing** steps end with **Publish**, which
   stays disabled ("Required activities incomplete") until Step 4,
   **Testing and integrations**, is done:
   - **Integrate with custom metering**: **Verify** passes once AWS has
     received a `MeterUsage` call for the product.
   - **Create a private offer to test**: a $0 test private offer (usage
     pricing). Its form fills in the seller account and AWS's five review
     accounts, the ones AWS adds to every limited product's allowlist.
3. **Publish > Submit for review**: "Publish to all AWS Marketplace buyers?";
   the review takes 3 to 5 business days.

**Edit visibility** on a Limited product offers only **Restricted**, which
takes the product off sale: never use it to go public.

### Microsoft Marketplace

The version must be new for every bundle (`#.#.#`); never
`cpa buildbundle --force` a version Partner Center has already taken.

```bash
VERSION=X.Y.Z
OUT="$(mktemp -d)/oneuptime-azure"
python3 HelmChart/Marketplace/build.py --marketplace azure --version "$VERSION" --out "$OUT"

az acr login --name oneuptimemarketplace --expose-token --output tsv --query accessToken | crane auth login oneuptimemarketplace.azurecr.io -u 00000000-0000-0000-0000-000000000000 --password-stdin
HelmChart/Marketplace/mirror-images.sh "$OUT/images.json"
```

Then build and push the bundle with Microsoft's packaging tool, on an x86-64
Linux or Windows machine with Docker:

```bash
docker run -it --rm -v /var/run/docker.sock:/var/run/docker.sock -v "$OUT:/data" --entrypoint /bin/bash mcr.microsoft.com/container-package-app:latest
```

and inside it:

```bash
az login
az acr login --name oneuptimemarketplace
cd /data
cpa verify
cpa buildbundle
```

Before the first submission, paste `createUIDefinition.json` into the
[createUiDefinition sandbox](https://portal.azure.com/#view/Microsoft_Azure_CreateUIDef/SandboxBlade)
and walk through both paths (new cluster, existing cluster).

In Partner Center, the plan's **Technical configuration**: add the new
bundle (tag `X.Y.Z`) beside the ones it lists, save, then **Review and
publish** (maintainer). Microsoft copies the bundle and images, scans them,
and the offer goes to **Preview**.

**How bundles are kept.** The plan's technical configuration lists every
bundle the offer has published, and Partner Center refuses a list without one
of them ("Previously published bundles cannot be removed", as 18.0.0 met on
30 November 2026). So a new release is added beside them, never in their
place, by hand or by the workflow. Its `partner_center.py update-bundle` reads
the plan's list from the draft and sends it whole, as the Product Ingestion
API takes it:

- every bundle the offer's preview or live lists stays, as Partner Center
  lists it;
- the new bundle is added last, replacing the draft's bundle of the same
  version when a run goes again;
- a bundle only the draft lists, which an earlier run added but whose
  publishing did not go through, is left out: the new release takes its place
  rather than Microsoft certifying it again. Before the offer has published
  anything, every bundle the draft lists stays.

The run's summary names the bundles it sent and any it left out. The plan
grows by one bundle a release; Microsoft's schema sets no limit on how many.

**Test** from the preview: in the Azure portal, as a preview-audience
subscription, create the app on a test AKS cluster, then
[check the installation](#checking-an-installation). Preview purchases are
billed like real ones, at USD 0.10 per user-hour: a day's test with one user
costs USD 2.40.

**Go live** (maintainer). Every minor and patch version reaches every
customer's cluster by itself (`autoUpgradeMinorVersion` in `mainTemplate.json`);
a major version waits for each customer's consent. Test before **Go live**:
there is no limited rollout.

### Google Cloud Marketplace

```bash
VERSION=X.Y.Z
TRACK="${VERSION%.*}"
OUT="$(mktemp -d)/oneuptime-google-cloud"
python3 HelmChart/Marketplace/build.py --marketplace google-cloud --version "$VERSION" --out "$OUT"

gcloud auth print-access-token | crane auth login us-docker.pkg.dev -u oauth2accesstoken --password-stdin
gcloud auth configure-docker us-docker.pkg.dev
HelmChart/Marketplace/mirror-images.sh "$OUT/images.json"
```

The mirror annotates every image with the listing's service
(`com.googleapis.cloudmarketplace.product.service.name=services/<service name>`,
which Google requires) and tags it with the track (`major.minor`) as well.
PostgreSQL it builds rather than copies, with Docker buildx: the official
image with Alpine's `su-exec` in place of `gosu`, which Google's scan refuses
(`google-cloud/postgres.Dockerfile`). Then the deployer, with Docker buildx
too (`--provenance=false` keeps build attestations out of the pushed image):

```bash
REGISTRY=us-docker.pkg.dev/oneuptime-marketplace/oneuptime/oneuptime-enterprise
SERVICE=oneuptime-enterprise.endpoints.oneuptime-marketplace.cloud.goog   # editions.json, google-cloud.serviceName
docker buildx build --platform linux/amd64 --provenance=false \
  --build-arg REGISTRY="$REGISTRY" --build-arg TAG="$VERSION" \
  --annotation "manifest:com.googleapis.cloudmarketplace.product.service.name=services/$SERVICE" \
  --tag "$REGISTRY/deployer:$VERSION" --tag "$REGISTRY/deployer:$TRACK" \
  --push "$OUT"
```

The deployer replaces the kubectl in Google's `deployer_helm` with one
pinned by version and sha256 (`KUBECTL_VERSION` and `KUBECTL_SHA256` in
`google-cloud/deployer.Dockerfile`): `deployer_helm` 13.0.18 ships a kubectl
built with a Go that Google's scan refuses. The build stops if
`deployer_helm` moves to another Kubernetes minor, since the swap would then
replace nothing: move the pin to that minor. Drop the swap once
`deployer_helm`'s own kubectl passes the scan.

**Testing is Google's**: its review installs and tests each version we
submit. We keep no GKE test cluster: it would cost money (the usage
verification's, step 9 of the setup, goes once Google is done). Only to
reproduce a failure Google reports, on a cluster the maintainer approves,
Google's `mpdev` runs the same checks:

```bash
kubectl apply -f "https://raw.githubusercontent.com/GoogleCloudPlatform/marketplace-k8s-app-tools/master/crd/app-crd.yaml"
docker run gcr.io/cloud-marketplace-tools/k8s/dev cat /scripts/dev > ~/bin/mpdev && chmod +x ~/bin/mpdev
mpdev doctor
mpdev verify --deployer="$REGISTRY/deployer:$VERSION"
```

`mpdev verify` installs the app, waits for it to be ready (up to 30 minutes:
the first start migrates the database), runs the tester (it opens
`/status/ready`, `/status`, `/dashboard` and `/accounts` through nginx, under
the deployment's own host) and removes the app.
`mpdev` gives the deployment a reporting secret that is not real, so such an
installation logs that it cannot report and stays unlicensed: expected.

In Producer Portal, add the version on the **Container images** page (the
deployer image and its track; step 8 of the setup lists the fields), then
**Submit** it for review (maintainer).

**Pushing a version again** (a fix after a failed validation): the workflow
finds the version's deployer in Artifact Registry and pushes nothing, so
remove that tag first. The image itself stays, under the track's tag, until
the run moves it:

```bash
gcloud artifacts docker tags delete "$REGISTRY/deployer:$VERSION"
```

Then run the workflow for the version and `google-cloud`. Once it finishes,
load the **Container images** page (one opened before lists the old digest
alone) and **Edit** the releases: the track's old digest shows as **Out of
sync**; pick the track again at its new digest (the other fields stay), then
**Save and Validate**. 15.0.0 went to Google a second and a third time this
way, on 17 and 18 November 2026.

The workflow cannot run while a OneUptime release is in flight:
`PrioritizeReleaseRuns.sh` cancels every other run. Then build and push the
deployer by hand instead (above), over both of its tags. This changes the
deployer alone, where the workflow would also build PostgreSQL again.
15.0.0 went to Google a fourth time this way, on 24 November 2026, with the
listing's icon.

On that published product, **Save and Validate** hung twice, with the panel
spinning and nothing saved: first after the console timed out ("This page
isn't available at the moment"), then for 50 minutes. It saved at once from
a freshly loaded page: the page then reads "Validation is running and might
take up to 2 hours to complete", and the releases table shows the new
digest. If the panel spins for more than a few minutes, reload the
**Container images** page and check the digest there before saving again.

**Fixing one image by hand** (a scan finding in a package of a released
image, before a OneUptime release with the fix can go to Google): build the
fix as a layer over the released image's digest, and push it over both of
that image's tags. The deployer and the other images stay as they are;
**Retry** on the failed validation (the **Container images** page) runs it
again. 15.0.0's nginx image got nginx 1.30.7 this way on 25 November 2026
(CVE-2026-97205):

```dockerfile
FROM us-docker.pkg.dev/oneuptime-marketplace/oneuptime/oneuptime-enterprise/nginx@sha256:7f416a6eaa9edbc4930bd7c5eb81fcf00a49039e7e5ff56d87f60dd4d3e30354
RUN apk add --no-cache -X "https://nginx.org/packages/alpine/v3.24/main" \
        nginx=1.30.7-r1 \
        nginx-module-acme=1.30.7.0.4.2-r1 \
        nginx-module-njs=1.30.7.1.0.2-r1
```

nginx and its modules move together, since each module is built for one
nginx version; the official image keeps nginx.org's signing key. Push it
with a `docker-container` builder and OCI media types. Docker's default
builder pushes a Docker manifest, which carries no annotation, so the image
would lack the listing's service:

```bash
docker buildx create --name gcp-fix --driver docker-container
docker buildx build --builder gcp-fix --platform linux/amd64 --provenance=false --sbom=false \
  --annotation "manifest:com.googleapis.cloudmarketplace.product.service.name=services/$SERVICE" \
  --output type=registry,oci-mediatypes=true \
  --tag "$REGISTRY/nginx:$VERSION" --tag "$REGISTRY/nginx:$TRACK" .
docker buildx rm gcp-fix
```

Before pushing, compare the image's packages with the released one's
(`apk info -v`: only the fixed ones change), and start it with the nginx
container's environment from a test installation: `nginx -t` fails on the
image alone. **Retry** takes the image at its new tag: the run of 25
November, three minutes after the push, no longer flagged nginx. The report
lists only the images with findings, each by digest.

Release 15.0's runner and deployer got a kubectl built with Go 1.26.11 the
same way on 27 November 2026 (CVE-2026-97040), each a single layer over the
released digest: `COPY --chmod=0755 kubectl /usr/local/bin/kubectl` in the
runner, and the same over `/opt/kubectl/v1.37/kubectl` (where
`/opt/kubectl/default` points) in the deployer, each binary checked against
the `.sha256` file dl.k8s.io publishes next to it. **Retry** runs the
validation again with the deployer at the digest the release was saved
with, and takes the other images by tag: a new deployer needs the release
saved again at its new digest (**Pushing a version again**, above).

## Checking an installation

We run no test installations: each marketplace's review tests every version.
Use this when an installation needs looking at, such as a buyer's (with them),
one the maintainer approved to reproduce a problem, or Google's usage
verification (step 9 of the Google setup):

1. **It runs**: every pod is ready (the first start migrates the database:
   allow up to 30 minutes), and `https://<domain>/status/ready` answers.
2. **It reports**: within an hour, the app (or worker) logs a line like
   `<marketplace> accepted N user-hours for <hour>`, after the prefix every
   billing line starts with (`OneUptime Enterprise marketplace billing`). A
   line saying usage "cannot be reported ... until this is fixed" lists what
   the installation is missing (no IAM role, no Region, no reporting
   secret...).
3. **It is licensed**: the dashboard's edition label says **Enterprise
   Edition**, and opening it shows "Licensed through <marketplace>". As a
   master admin, `GET /api/global-config/license` returns `marketplaceBilling`
   with `verifiedAt` set, `pendingReportCount` 0 and no `lastProblem`.
4. **It bills the right number**: the marketplace's own usage report shows the
   installation's user count for each hour (a day or two later).
5. **It stops when the purchase stops**: cancel the test subscription. The
   next report is refused, the edition label says **Enterprise Edition
   (Marketplace Subscription Ended)**, and the Enterprise features stop. The
   Community Edition keeps working.

## Private offers

Nothing needs switching on for private offers: each marketplace makes them
on a published product. Each offer is a maintainer's decision (its price,
term and customer); an agent can draft one and stop before sending it.

- **AWS**: **Offers > Create private offer** in the Management Portal: the
  buyer's AWS account IDs, a custom price for `users` (per user-hour), and
  optionally a contract term with a payment schedule (overage at the metered
  price). AWS's fee on a private offer is 3% below USD 1M.
- **Microsoft**: **Marketplace offers > Private offers** in Partner Center:
  a customer private offer (the buyer's billing account or tenant) with a
  percentage discount or an absolute price for the `enterprise` plan's
  `users` meter, and its start and end dates; the buyer accepts it in the
  Azure portal. A multiparty private offer lets a Microsoft partner resell
  it. Turn on the listing's **request a private offer** option so buyers can
  ask from the listing.
- **Google Cloud**: **Offers** in Producer Portal: a private offer for the
  buyer's billing account, with a committed-use discount (a commitment plus
  overage) or a usage discount, a term of up to five years and a payment
  schedule.

## Listing content (paste-ready)

Trim each field to its marketplace's limit. Logos and screenshots: as in
[RELEASING.md](RELEASING.md#listing-content-paste-ready) (square PNG logo from
`packages/Home/Static/img/OneUptimePNG/`; 1280x720 PNG screenshots with
captions, approved by a maintainer).

**Name:** OneUptime Enterprise. Never call it "self-hosted" (the maintainer's
rule): say where it runs instead, as the copy below does. The live Microsoft
listing keeps "OneUptime Enterprise (self-hosted)", the maintainer's choice on
17 November 2026.

**Search summary (≤ 100 characters):**

```text
OneUptime Enterprise in your own Kubernetes cluster: monitoring, status pages, on-call and APM.
```

**Short description (plain text, one line):**

```text
OneUptime Enterprise in your own Kubernetes cluster: uptime monitoring, status pages, on-call, incident management, logs, traces and metrics, billed per user by the hour through this marketplace.
```

**Highlights (AWS asks for three):**

```text
Monitoring, status pages, on-call, incidents, logs, traces and metrics in one platform, in your own cluster.
Billed per user by the hour on your cloud bill. No license key and no minimum.
Built on OpenTelemetry, with an open-source (Apache 2.0) core.
```

**Description:**

```text
OneUptime Enterprise in your own Kubernetes cluster: one platform for the
whole incident lifecycle, with your data in your own cloud account.

- Uptime monitoring: websites, APIs, ping, ports, SSL certificates, DNS and
  synthetic browser checks.
- Status pages: branded public and private status pages with email, SMS and
  webhook subscribers.
- On-call and alerts: schedules, rotations and escalation policies, with
  alerts by SMS, phone call, push, email, Slack and Microsoft Teams.
- Incident management: declare, triage and communicate incidents, with
  timelines, runbooks and post-mortems.
- Observability: logs, traces, metrics, APM, error tracking, profiles and
  session replay, built on OpenTelemetry.
- Enterprise Edition: SCIM provisioning, audit logs, team compliance,
  retention by telemetry type and the OneUptime Health dashboards.

Pricing: $0.10 per user per hour (about $73 per user per month), billed every
hour on your cloud bill for each person with a OneUptime login. Status page
subscribers are not billed. No license key: your marketplace subscription
licenses the Enterprise features. Your cloud provider bills the cluster as
usual. For annual pricing and volume discounts, ask us for a private offer:
https://oneuptime.com/enterprise/demo

OneUptime runs its own PostgreSQL, ClickHouse and Valkey in the cluster. It
needs at least 3 nodes of 2 vCPUs and 8 GiB (4 vCPUs and 16 GiB recommended),
a default StorageClass and load balancer support.
```

No full stop straight after a link: AWS's listing put the one after
`https://oneuptime.com/enterprise/demo` on a line of its own, and a link
checker that keeps it gets a 404 (`/enterprise/demo.`). AWS's description is
this copy with "your AWS bill", "AWS bills the cluster" and the EKS cluster
spelled out.

**Usage instructions (AWS delivery option):**

```text
Before you install:
1. An Amazon EKS cluster with at least 3 nodes of 4 vCPUs and 16 GiB of
   memory, the Amazon EBS CSI driver with a default StorageClass, and an IAM
   OIDC provider:
   eksctl utils associate-iam-oidc-provider --cluster <cluster> --approve
2. The oneuptime service account, with an IAM role that has the
   AWSMarketplaceMeteringFullAccess policy. Create both with this command, in
   place of the eksctl command in step 1 of the General launch instructions on
   this page (that one attaches a role you would have to create first):
   eksctl create iamserviceaccount --name oneuptime --namespace oneuptime --cluster <cluster> --attach-policy-arn arn:aws:iam::aws:policy/AWSMarketplaceMeteringFullAccess --approve --override-existing-serviceaccounts
   OneUptime reports its users to AWS Marketplace every hour with this role;
   without it, the Enterprise features stay off.

Install with the commands in step 2 of the General launch instructions. In the
helm install command, set these values:
   serviceAccount.name=oneuptime (the service account above)
   host=<your domain name>, for example oneuptime.example.com
   httpProtocol=https if a certificate is in front of OneUptime, otherwise http

Then point the domain name at the load balancer (the EXTERNAL-IP of the
service ending in -nginx: kubectl get service --namespace oneuptime) and open
it to create the first account. The first start migrates the database and
takes a few minutes. Within the hour, the dashboard's edition label shows the
Enterprise Edition, licensed through AWS Marketplace.

To upgrade, run helm upgrade with a newer version of this chart and the same
values.

Guide: https://oneuptime.com/docs/en/installation/cloud-marketplaces
Support: https://oneuptime.com/support
```

**Support description (AWS):** its only link is the support page. AWS made the
last link of the first one (Documentation: https://oneuptime.com/docs) the
listing's **Get support** button, which then opened the docs.

```text
Email support@oneuptime.com or visit https://oneuptime.com/support for help. We
provide global coverage Monday through Friday, and most requests receive a
response within one business day. Enterprise plans include a dedicated Slack
channel, priority response times and direct access to our engineering team.
```

**Additional resources (AWS):** each link goes straight to its page, in English
(`/docs/en/...`), not to an address that redirects there. AWS's review refused
the first request to make the listing public for broken links (2026-10-20)
without naming one; two of its links redirected then, and Get support opened
the docs.

- Installing from AWS Marketplace: https://oneuptime.com/docs/en/installation/cloud-marketplaces
- Enterprise Edition: https://oneuptime.com/docs/en/self-hosted/enterprise

**Release (Google's Container images page):** the **Version title** is the
track, as Producer Portal fills it in (`15.0`): the track's images take each
patch version, so it stays right. The description (at most 128 characters,
with the track's number) and the command-line deployment links:

```text
The 15.0 releases of OneUptime Enterprise. What each one changes: https://github.com/OneUptime/oneuptime/releases
```

- Public git repo URL: https://github.com/OneUptime/oneuptime.git
- Deploy documentation URL: https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Marketplace/google-cloud/README.md

**Refund policy (draft; the maintainer decides):**

```text
OneUptime is billed by the hour for the users of each installation, so you pay
only for the hours you run it. Contact https://oneuptime.com/support about any
charge you believe is wrong; we review every request.
```

**Dimension / meter / metric (all three):** ID `users`; display name "Users";
description (AWS takes at most 90 characters):

```text
Each OneUptime user (anyone with a login), per hour. Status page subscribers are free.
```

## Operating it

- **The job**: `EnterpriseMarketplace:ReportUsage`, every 15 minutes and at
  startup, on the worker (or the app, when there is no worker). A Valkey lock
  keeps one run at a time across pods.
- **The state**: one JSON column, `GlobalConfig.enterpriseMarketplaceBilling`
  (written by the job only, readable by master admins as `marketplaceBilling`
  in `GET /api/global-config/license`): the hours observed, the reports not
  yet accepted, the last accepted report, when the marketplace last accepted
  or refused one, and the last problem.
- **Logs**: every line starts with
  `OneUptime Enterprise marketplace billing`. **"were NOT billed"** marks
  usage that will never be billed (a refusal, a conflicting record, a report
  too old to send): money lost, look at each one. **"cannot be reported ...
  until this is fixed"** is a setup problem on the buyer's side, with the
  reasons; the usage is kept until it is fixed or too old.
- **A buyer whose Enterprise features stopped**: the edition label says why.
  "Marketplace Reports Failing" means the reports are not getting through: the
  logs say why, and the 30-day grace period gives them time. "Marketplace
  Subscription Ended" means the marketplace refused the installation (the
  purchase was cancelled or suspended, or the installation is not the one
  purchased: they subscribe again), or the reports kept failing past the
  grace period; the edition dialog says which.
- **Moving an installation between marketplaces**: the usage still owed to
  the old marketplace is logged as not billed, and the new one starts fresh.

## The Kubernetes agent as an Amazon EKS add-on

A second, free product on AWS Marketplace, in the same seller account: the
Kubernetes agent ([HelmChart/Public/kubernetes-agent](../../../../../HelmChart/Public/kubernetes-agent)),
which buyers add to an EKS cluster from the EKS console's **Get more add-ons**
next to Datadog's, Dynatrace's and New Relic's. It sends to OneUptime Cloud or
a self-hosted OneUptime; nothing in it is billed or licensed. Buyers read
[Install as an Amazon EKS add-on](https://oneuptime.com/docs/telemetry/kubernetes-agent#install-as-an-amazon-eks-add-on)
(`packages/App/FeatureSet/Docs/Content/<lang>/telemetry/kubernetes-agent.md`,
in every docs language).

|                     |                                                                                                                                                                                                                                  |
| ------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Product             | Container product, free, with one **Amazon EKS add-on** delivery option per version (`EksAddOnDeliveryOptionDetails`)                                                                                                            |
| Add-on              | `kubernetes-agent`, which EKS names `<seller alias>_kubernetes-agent` (editions.json `sellerAlias`, expected `oneuptime`); type `monitoring`; namespace `oneuptime-agent`. None of the three can change once a version has them  |
| Kubernetes versions | `compatibleKubernetesVersions` in `aws-eks-addon/delivery-option.json`: EKS's standard-support versions (1.34 to 1.37 on 2026-10-18)                                                                                             |
| What the buyer does | Creates the Secret `oneuptime-ingestion-key` (key `api-key`) in `oneuptime-agent`, then adds the add-on: no IAM role, no Helm                                                                                                    |
| A new version       | Published as **Limited** (the seller account's EKS clusters in ap-northeast-2, Seoul) once AWS has ingested it (5 to 10 business days), tested by us there on every Kubernetes version it names, then made public on our request |

### What the add-on is

`build.py --marketplace aws-eks-addon` builds the agent chart for AWS's add-on
rules (Seller Guide, "Requirements for Amazon EKS add-on products"), and the
marketplace suite checks each rule:

- **Every image from the add-on product's repositories**, linux/amd64 and
  linux/arm64 only: the collector, eBPF instrumentation, kube-state-metrics,
  OpenCost, Prometheus, and OneUptime's agent (`oneuptime/agent`), which runs
  the log tailer, the cost poller and the AI agent, as one image in the
  repository `agent` (`aws-eks-addon/images.json`). Third-party images keep
  the chart's pins; OneUptime's are tagged with the release, not `release`,
  and keep their own names: the agent chart refuses to run the removed Node
  images (`kubernetes-log-tailer`, `kubernetes-cost-agent`,
  `kubernetes-ai-agent`) as the agent, by name. A release from before the
  agent (18.7.0 and earlier) still ships those Node images, to the
  repositories of the same names.
- **No secret in the configuration.** EKS refuses a configuration schema that
  takes keys, and shows configuration values in plain text: the agent reads
  the ingestion key from the Secret `oneuptime.existingSecretName` names
  (default `oneuptime-ingestion-key`), which the buyer creates.
- **The cluster's name from EKS**: the delivery option's environment override
  sets `clusterName` to `${AWS_EKS_CLUSTER_NAME}` at install. AWS's own checks
  render the chart without it, so values.yaml carries the placeholder
  `set-by-amazon-eks`; a cluster that shows up under that name in OneUptime
  means the override did not reach it.
- **What a buyer may set** is `aws_mp_configuration_schema.json`
  (`aws-eks-addon/configuration-schema.json`, JSON Schema draft-07: EKS takes
  no 2020-12): the URL, the Secret's name, labels, the `eks-fargate` preset,
  logs, eBPF, the AI agent, kube-state-metrics and costs on or off, and
  `kubeletstats.nodesProxy`, which drops `nodes/proxy` (CIS Kubernetes
  Benchmark 5.1.10) once every node runs Kubernetes 1.33 or later; by default
  (`auto`) the role grants it on EKS 1.34 and 1.35, whose nodes may run older
  kubelets. Each default there is the add-on's values.yaml's. The chart's own
  schema is open at its root, for the `k8version` value EKS renders add-ons
  with.
- **The add-on says it is the add-on**: values.yaml sets `installedAs:
  aws-eks-addon`, which a buyer cannot change, and the agent's ClusterRole
  carries it as its `oneuptime.com/installed-as` label. Where the role fails
  CIS 5.1.10, the cluster's Compliance page names the add-on's configuration
  value that drops `nodes/proxy` instead of a Helm `--set`.
- **Nothing EKS cannot run**: no hook, no `lookup`, no CRD, no Release object
  but `.Name` and `.Namespace`, no subchart; no profiler and no debug sidecar
  (not offered, so their images are not shipped). Resources are named as the
  Helm install names them (`fullnameOverride: kubernetes-agent`).
- **eBPF is on**, as in the Helm install: its DaemonSet runs privileged, which
  AWS's least-privilege rule may question (eBPF sensors such as groundcover's
  and Upwind's are EKS add-ons). `ebpf.enabled: false` turns it off.

### One-time setup (maintainer)

1. **Create the product** (an agent may draft it; the maintainer submits it):
   **Server products > Create server product > Container**. Pricing **Free**.
   Product information from [the add-on's listing content](#the-add-ons-listing-content);
   EULA: the maintainer's choice (the agent is Apache-2.0). Initial repository
   `kubernetes-agent` (`helm push` names the chart's repository after the
   chart). **Submit** moves it to **Limited**.
2. **Its ID into the code** (agent, pull request): `aws_catalog.py find-product`
   lists the seller's container products; put the new one's ID in
   `editions.json`, `aws-eks-addon.productId`.
3. **Repositories**: `python3 HelmChart/Marketplace/automation/aws_catalog.py add-repositories --edition aws-eks-addon`
   creates `kubernetes-agent` (if the wizard did not) and one per image. They
   share the seller prefix with the Enterprise product's (`aws-eks-addon.registry`),
   under names that product does not use.
4. **The release role**: run `ci_setup.py aws --apply` again, so the workflow's
   role may add versions to the new product and list its open change sets.
5. **The add-on delivery option**: **Request changes > Add new version** must
   offer an **Amazon EKS add-on** delivery option. If it does not, ask AWS
   Marketplace Seller Operations (**Contact us** in the Management Portal) to
   enable EKS add-on delivery for the product: name the add-on
   (`kubernetes-agent`), its type (`monitoring`), its namespace
   (`oneuptime-agent`), the Kubernetes versions, and that it needs no IAM
   permissions. Confirm the seller alias EKS will put before the name, and
   correct `sellerAlias` (and the docs' `oneuptime_kubernetes-agent`) if it
   is not `oneuptime`.
6. **Ready**: set `"ready": true` for `aws-eks-addon` in `editions.json`.

### Releasing a version

The Marketplace Release workflow does it, as for the other editions:
`aws-eks-addon-push` builds the edition from the released agent chart, copies
its images and pushes its chart; `aws-eks-addon-publish`, once a maintainer
approves it, adds the version (`AddDeliveryOptions`, Visibility Limited) and
writes the testing steps to the run's summary. **The weekly run adds no new
add-on version while AWS is still applying one, or one is Limited**: each
version costs AWS's ingestion and our testing, so they never pile up. A run
by hand (**marketplaces**: `aws-eks-addon`) ships whatever.

**Before the first release whose agent chart runs `oneuptime/agent`** (the
first after 18.7.0), the product needs the repository `agent` (maintainer,
once): **Request changes > Add repositories**, name `agent`. Until it has it,
the workflow's "Copy the images" step fails for that release, as crane finds
no repository to copy the agent to.

By hand:

```bash
VERSION=X.Y.Z
OUT="$(mktemp -d)/oneuptime-eks-addon"
python3 HelmChart/Marketplace/build.py --marketplace aws-eks-addon --version "$VERSION" --out "$OUT"
HelmChart/Marketplace/mirror-images.sh "$OUT/images.json"
helm package "$OUT/kubernetes-agent" --destination "$OUT"
helm push "$OUT/kubernetes-agent-$VERSION.tgz" "oci://709825985650.dkr.ecr.us-east-1.amazonaws.com/<sellerName>"
python3 HelmChart/Marketplace/automation/aws_catalog.py plan --edition aws-eks-addon --images-json "$OUT/images.json" --version "$VERSION" --out "$OUT/change-set.json"
python3 HelmChart/Marketplace/automation/aws_catalog.py submit --change-set "$OUT/change-set.json" --name "OneUptime Kubernetes agent $VERSION"
```

**Testing (maintainer; it costs money)**: once the request shows **Success**
(the version is Limited), in the seller account, in ap-northeast-2:

1. Create an EKS cluster on each Kubernetes version the version names, with
   two small nodes (one amd64, one arm64 Graviton, so both images run).
2. In each: create the namespace `oneuptime-agent` and the Secret
   `oneuptime-ingestion-key` with a test project's ingestion key, then
   `aws eks create-addon --cluster-name <cluster> --addon-name oneuptime_kubernetes-agent --addon-version <version>`.
3. Check the add-on is `ACTIVE`, every pod runs, and the cluster shows in
   OneUptime under its EKS name (not `set-by-amazon-eks`) with metrics, logs
   and eBPF traces. Try a configuration value (`{"kubeStateMetrics": {"enabled": true}}`
   with `update-addon`), and on one cluster a Fargate profile with
   `{"preset": "eks-fargate"}`. On a 1.34 or 1.35 cluster, whose nodes run
   1.33 or later, `{"kubeletstats": {"nodesProxy": false}}`: the
   `kubernetes-agent` ClusterRole loses `nodes/proxy`
   (`kubectl get clusterrole kubernetes-agent -o yaml`), every node still
   sends its CPU, memory and disk, and the cluster's Compliance page passes
   CIS 5.1.10 for the agent's binding.
4. Keep the clusters until AWS makes the version public; scale the nodes down
   meanwhile.

**Going public**: `python3 HelmChart/Marketplace/automation/aws_catalog.py go-public --version X.Y.Z`
(the maintainer, signed in: the workflow's role cannot), which asks AWS to
make that version public (`UpdateDeliveryOptionsVisibility`); AWS refuses it
until the testing is done. The first time, the product itself must be public
first: **Request changes > Update visibility**.

**New EKS versions**: AWS gives sellers 45 days after a new EKS version is
generally available to support it. Test the newest add-on version on it, add
it to `compatibleKubernetesVersions` (the next version carries it), and drop
versions that leave extended support.

### The add-on's listing content

**Name:** OneUptime Kubernetes Agent

**Short description:**

```text
The OneUptime Kubernetes agent as an Amazon EKS add-on: your cluster's metrics, events, pod logs and eBPF traces in OneUptime, installed and upgraded by EKS.
```

**Long description** (AWS asks an add-on to another product, and one that
needs an ongoing connection, to say so):

```text
The OneUptime Kubernetes agent sends your EKS cluster's metrics, Kubernetes events and pod logs to OneUptime over OpenTelemetry, and with eBPF the traces, request metrics and service map of every pod, with no code changes and no SDKs. It also runs the Kubernetes AI agent, which runs read-only kubectl while OneUptime AI investigates an incident or alert on the cluster.

This product extends the functionality of OneUptime and without it, this product has very limited utility: it needs a OneUptime project, on OneUptime Cloud (also on AWS Marketplace) or on your own OneUptime. This product requires an ongoing internet connection to that OneUptime, over HTTPS.

Before you add it, put your OneUptime ingestion key in the Kubernetes Secret oneuptime-ingestion-key, in the oneuptime-agent namespace. Guide: https://oneuptime.com/docs/telemetry/kubernetes-agent#install-as-an-amazon-eks-add-on
```

**Highlights:** metrics, events and pod logs from every node, with no
configuration; eBPF traces and the service map, with no code changes;
read-only AI investigations of the cluster's incidents.

The delivery option's description and usage instructions are
`aws-eks-addon/delivery-option.json` (the workflow sends them).

## Policy questions to settle before submitting

Settle these with each marketplace before the first submission; each can
cost a review round.

- **AWS: password-based authentication.** AWS's
  [container policies](https://docs.aws.amazon.com/marketplace/latest/userguide/container-product-policies.html)
  say services in the containers must not use password-based authentication,
  "even if the password is generated". OneUptime's bundled PostgreSQL,
  ClickHouse and Valkey authenticate inside the cluster with passwords the
  chart generates into Kubernetes Secrets, and people sign in to OneUptime
  with a password or single sign-on. Ask Seller Operations, before building
  anything around it, whether this applies to an application's own users and
  to databases reachable only inside the cluster.
- **AWS: secrets in the chart's schema.** AWS's chart validation refuses a
  configuration schema with fields that take passwords, keys or secrets.
  `values.schema.json` has some (`oneuptimeSecret`, `encryptionSecret`, the
  database passwords); each can come from an existing Secret instead
  (`externalSecrets`). If AWS flags them, drop them from the AWS edition's
  schema.
- **AWS: running as root.** Images "should be configured to run with non-root
  privileges by default"; the OneUptime `nginx` and `probe` images run as
  root. A recommendation, not a rule: expect the question.
- **Google: the product type, the registry and consumption tracking**:
  answered by Producer Portal and Google's Partner Support Desk, except how
  buyers' clusters get the label (step 2 of the Google setup).
- **Vulnerability scans on every release**, on all three (see
  [Before every release](#before-every-release)).

## Known gaps

- **The Google Cloud app's user guide is untried on a cluster.** Google's
  review requires a user guide
  ([requirements](https://docs.cloud.google.com/marketplace/docs/partners/kubernetes/create-app-package),
  checked on 17 November 2026):
  [`HelmChart/Marketplace/google-cloud/README.md`](../../../../../HelmChart/Marketplace/google-cloud/README.md),
  written on 17 November 2026, with every section it asks for and its
  commands checked against the edition built from 15.0.0, but not run on a
  GKE cluster. Its image path,
  `marketplace.gcr.io/oneuptime-marketplace/oneuptime-enterprise`, is where
  **Publish** put release `15.0` on 24 November 2026 (step 10 of the Google
  setup).
- **The Google Cloud app's deploy-info IDs are inferred.** The `Application`
  names partner `oneuptime-marketplace` and product `oneuptime-enterprise`
  (`google-cloud/application.yaml`): the project and product of the
  listing's service, the path Google copied our images under. Producer
  Portal shows no partner ID to a project; the deployer only checks that
  both are there. Confirm them with the Partner Engineer if Google's review
  objects.
- **Google Cloud deployments have no upgrade path from the console yet.**
  Google pins a deployment to the image digests it installed and never
  updates it; a new version only becomes the default for new deployments,
  and breaking changes go on a new track. The user guide updates a
  command-line deployment by installing the new version over it with the
  same secrets file; a console deployment, it and the buyer guide say, waits
  for support. Asked on case 77498377 on 30 November 2026; the listing went
  public on 1 December without an answer, so settle it with the Partner
  Engineer before the first buyer needs an upgrade.
- **ClickHouse is missing from the Google Cloud app's components in release
  15.0** ([#10989](https://github.com/OneUptime/oneuptime/issues/10989)).
  The console's **Applications** page lists the resources labelled
  `app.kubernetes.io/name: <app name>`. Google's deployer adds that label only
  where a resource has none, and the chart labelled ClickHouse's StatefulSet,
  Services, ConfigMap and Secret `clickhouse`, so they were missing from the
  list and from the app's status. Deleting the app still removed them, since
  they carry its owner reference. Fixed in the chart
  ([#11018](https://github.com/OneUptime/oneuptime/pull/11018)): in the Google
  Cloud edition they carry the app's name (`oneuptime.appNameLabel`), from
  the first release after 17.2.0 on. The chart suite's marketplace checks
  render the edition under another app's name and hold every resource to it.
- **No GKE Autopilot.** Google Cloud Marketplace's Kubernetes apps cannot be
  installed on Autopilot clusters: buyers need a Standard cluster. The buyer
  guide does not say so yet.
- **Google's version is added by hand** in Producer Portal: Google has no API
  for it. The workflow pushes everything and writes what to add.
- **The automation has met the real listings only in part.** Checked against
  them on 2026-10-18: AWS's product description (a draft lists a placeholder
  version), and what Partner Center answers at the Product Ingestion API's
  preview versions: it spells `externalId` and `jobId`, and a bundle
  reference's `tenantId` and `subscriptionId` (the docs' examples then said
  `tenantID` and `subscriptionID`, which it refuses), and answers 400 ("has
  no published submission"), not 404, for a target the offer was
  never published to. And `cpa` 1.3.59 reads the ARM template from
  `clusterArmTemplate`, as Microsoft's samples spell it (the docs' table says
  `clusterARMTemplate`, which it rejects as missing). AWS refused 14.0.72's
  version (MISSING_VALUES_IMAGE_REFERENCE): it takes an image only as
  values.yaml spells it out with a repository and its registry and tag beside
  it, not as a full reference in `image.overrides`; the chart takes that form
  since 2026-10-19, and `build.py` refuses an AWS edition of an older release.
  AWS's version change set first succeeded with 14.0.76 (2026-10-20). Not
  yet: Microsoft's publish to preview, until its first success. Its first
  try, 18.0.0 on 2026-11-30, was refused: the request listed only the new
  bundle, and Partner Center will not drop one the offer has published. The
  request keeps them now ([Microsoft Marketplace](#microsoft-marketplace)).
  And since 1 December 2026 `partner_center.py` speaks the API's generally
  available version for containers, `2026-11-01`, the only one Microsoft's
  container guide documents (checked that day): the technical configuration
  without `payloadType`, which the guide calls obsolete, and every publish
  naming the offer's modules, as `2026-11-01` requires (`property`,
  `listing`, `plans`, `availability`, and `resell` once the offer has a
  reseller resource set), so a publish still takes the whole draft to
  preview, and the whole preview to live. Microsoft has announced no
  retirement of the preview versions, which Partner Center still answered on
  2026-11-30; the script moved before its first publish succeeds, so that one
  proves the version Microsoft documents. Unverified until the next try: that
  Partner Center takes the published bundles back as they are, though our
  registry's purge may have deleted them since (it keeps the newest release,
  and any from the last 7 days); and that `2026-11-01` answers as the preview
  versions did: with the spellings above (its docs and schemas use them too),
  and with 400 for a target the offer was never published to.
- **AWS's hidden placeholder versions.** Both AWS container products carry a
  version AWS made with them, `draft-product-placeholder-version_hidden`,
  that refuses changes (FIELD_NOT_ALLOWED_TO_CHANGE). On the Enterprise
  product's Limited listing it is the version shown first, with placeholder
  text. AWS's support assistant named its deployment resource,
  `709825985650.dkr.ecr.us-east-1.amazonaws.com/placeholder:1.0`, as the
  "broken link" AWS's review refused the listing for, twice, but Seller
  Operations answered on case 00966062 (3 December 2026) that it is an image
  location, not a web address, and that every link of the listing and of
  14.0.76 loads. The one broken link their check found was a GitHub commit
  link in 18.0.0's release notes, added after both refusals (see
  [AWS Marketplace](#aws-marketplace)). If a request to go public is refused
  for broken links again, reply on the case with its request ID (the third,
  of 3 December 2026, is `bhvndj72wxlf5insgyav9tt9k`): AWS will ask its
  review team for the URL, and remove the placeholder itself if that is it. Only AWS can remove it. The portal offers **Restrict version** on it,
  but restricting needs a public product. The EKS add-on has one too.
- `mpdev verify` does not run in the workflow (it needs a GKE cluster, which
  costs money): Google's review runs the same checks on every version.
- Microsoft and Google editions install on `linux/amd64` nodes only.
- **The EKS add-on is Limited and untested on EKS.** AWS took 14.0.74 on
  2026-10-20 and its scan passed, in the add-on catalog of the seller
  account's ap-northeast-2 clusters only. Before it can go public it must be
  tested there on every Kubernetes version it names; History records no such
  test yet, and the credits asked for it (case 179248030800074) are still
  unassigned. Unverified until then: the seller alias, whether the
  environment override fills `clusterName` in, and the release name EKS
  renders with (the chart does not depend on it). Scanned with trivy 0.75.0
  on 2026-10-18, both architectures: no
  fixable critical finding in any of them; fixable high ones in
  kube-state-metrics v2.20.0 (9), Prometheus v3.15.0 (8), OpenCost 1.121.3
  (7), the collector 0.161.0 (4: Go 1.26.8 and x/net, fixed in 0.163.1),
  OBI v0.14.0 (4) and the AI agent's kubectl (13). Scan again before each
  submission (`trivy image --severity HIGH,CRITICAL --ignore-unfixed
  <source>`, for each source in the edition's `images.json`).

## History

Add a row for every product created, value recorded, submission, approval,
rejection, go-live and price change.

| Date       | Marketplace | What happened                                                                                       | Who        |
| ---------- | ----------- | --------------------------------------------------------------------------------------------------- | ---------- |
| 2026-10-17 | All three   | Pricing approved: per user-hour, USD 0.10, one public plan per marketplace, deals as private offers | Maintainer |
| 2026-10-17 | All three   | Billing, licensing and packaging merged with this guide; nothing submitted to any marketplace       | Agent      |
| 2026-10-17 | All three   | The Marketplace Release workflow and the one-time CI setup added; nothing set up yet                | Agent      |
| 2026-10-18 | All three   | The workflow ships weekly and skips what a marketplace has; the registries keep 3 releases by count | Agent      |
| 2026-10-18 | All three   | The editions turn off OneUptime's update check: buyers upgrade through their marketplace            | Agent      |
| 2026-10-18 | AWS         | Container product prod-5ijwaqpun3coo, code c8qvytt92i74r7bhzi6nxunsi, created as a draft (API)      | Agent      |
| 2026-10-18 | AWS         | Offer offer-nazez256wqin4 drafted: Standard EULA, Cloud's refund policy, `users` at USD 0.01        | Agent      |
| 2026-10-18 | Microsoft   | Offer `oneuptime-enterprise` drafted (API): plan `enterprise`, `users` at USD 0.10, Cloud's terms   | Agent      |
| 2026-10-18 | Microsoft   | Registry `oneuptimemarketplace` (Basic, daily purge); the release app is a Partner Center Manager   | Agent      |
| 2026-10-18 | Google      | Artifact Registry `oneuptime` (us, keeps 3 releases), the release service account and Workload ID   | Agent      |
| 2026-10-18 | GitHub      | Release environments (reviewers simlarsen, nawazdhandala) and variables; releases not enabled yet   | Agent      |
| 2026-10-18 | Microsoft   | First real run: cpa 1.3.59 wants `clusterArmTemplate`, not the docs' `clusterARMTemplate`; fixed    | Agent      |
| 2026-10-18 | AWS         | The Kubernetes agent's EKS add-on: edition, release jobs and docs added; no product created yet     | Agent      |
| 2026-10-19 | AWS         | Product prod-5ijwaqpun3coo and offer offer-nazez256wqin4 released to Limited                        | Maintainer |
| 2026-10-19 | Microsoft   | The registry's purge keeps each repository's newest release, and any from the last 7 days           | Agent      |
| 2026-10-19 | AWS         | AWS refused 14.0.72: MISSING_VALUES_IMAGE_REFERENCE; the chart takes registry, repository and tag   | Agent      |
| 2026-10-19 | AWS         | EKS add-on product prod-stb4grzn53gbw created and released to Limited                               | Maintainer |
| 2026-10-19 | AWS         | EKS add-on 14.0.74 added by the Marketplace Release workflow; AWS took it, Limited, on 10-20        | Maintainer |
| 2026-10-20 | AWS         | 14.0.76 added by the Marketplace Release workflow: the Enterprise product's first version           | Maintainer |
| 2026-10-20 | AWS         | Request to go public refused at once: no metering record yet for dimension `users`                  | AWS        |
| 2026-10-20 | AWS         | Second request reached AWS's review, refused for "Broken links" with no URL named                   | AWS        |
| 2026-10-20 | AWS         | Support case 179248030800074: credits to test the EKS add-on; still Unassigned on 11-17             | Maintainer |
| 2026-10-21 | Microsoft   | Offer `oneuptime-enterprise` seen live (publisher `oneupitme`); the website links it                | Agent      |
| 2026-10-27 | All three   | The editions turn off the daily check-in with oneuptime.com: the marketplace knows its buyers       | Agent      |
| 2026-10-30 | AWS         | The listing's links, and 14.0.76's, go straight to their pages (Catalog API)                        | Agent      |
| 2026-10-30 | AWS         | Request to go public, `users` at USD 0.10, refused again for "Broken links" with no URL named       | AWS        |
| 2026-10-30 | AWS         | The hidden placeholder version refuses changes: FIELD_NOT_ALLOWED_TO_CHANGE (see Known gaps)        | Agent      |
| 2026-10-30 | AWS         | Case 00966062: asked AWS to remove the placeholder version, the likely broken link                  | Maintainer |
| 2026-11-06 | Google      | Solution validation approved OneUptime Enterprise (self-hosted) (case 77153319); onboarding email   | Google     |
| 2026-11-06 | Google      | Project workspace: the onboarding email's roles granted on `oneuptime-marketplace`                  | Maintainer |
| 2026-11-06 | AWS         | Case 00966062 followed up; no answer                                                                | Maintainer |
| 2026-11-09 | Google      | Reminder of the project info form; Google's 60 days of onboarding help run from it                  | Google     |
| 2026-11-11 | Google      | Project info form submitted (Kubernetes App, seller HackerBay, Inc.); Producer Portal pending       | Agent      |
| 2026-11-11 | Google      | Decided: Google Cloud Marketplace sells only this Kubernetes app, not OneUptime Cloud (SaaS)        | Maintainer |
| 2026-11-11 | Google      | Case 77498377: Producer Portal turns on once we answer that the form and the roles are done         | Google     |
| 2026-11-13 | AWS         | Seller account's KYC business verification passed, after a clearer certificate of status            | AWS        |
| 2026-11-17 | Google      | Rechecked: roles, security contact and Container Analysis API in place; no product or images yet    | Agent      |
| 2026-11-17 | Google      | Answered case 77498377 (form and roles done) the day it was to close; Producer Portal pending       | Agent      |
| 2026-11-17 | Google      | Producer Portal on: Google sent the next steps on case 77498377                                     | Google     |
| 2026-11-17 | Google      | Product `oneuptime-enterprise` created (Kubernetes App); its service name is editions.json's        | Agent      |
| 2026-11-17 | Google      | Listing and `enterprise` plan saved as drafts: `users` per hour at USD 0.10; nothing submitted      | Agent      |
| 2026-11-17 | Google      | EULA: OneUptime's terms, as on Microsoft. Tax: one of two answers, so not saved yet                 | Maintainer |
| 2026-11-17 | Google      | editions.json marks the Google edition ready; the app's user guide written                          | Agent      |
| 2026-11-17 | Google      | Payments profile done: W-9 accepted; the bank account's verification takes 2 to 3 days              | Maintainer |
| 2026-11-17 | Google      | Tax Category: all five questions answered No, so the plan is complete                               | Maintainer |
| 2026-11-17 | Google      | Decided: the product is OneUptime Enterprise, never "self-hosted"; the listing renamed              | Maintainer |
| 2026-11-17 | Google      | Product details and pricing reviews submitted, with the maintainer's go-ahead                       | Agent      |
| 2026-11-17 | Google      | 15.0.0's images and deployer pushed by the release workflow, run by hand                            | Agent      |
| 2026-11-17 | Google      | Release `15.0` saved on the Container images page; Google's validation running                      | Agent      |
| 2026-11-17 | Google      | Validation of `15.0` failed: the deployer job on all three test clusters; gosu in PostgreSQL        | Google     |
| 2026-11-17 | Google      | Edition fixed: deployer values, deploy-info, the tester's image; PostgreSQL built without gosu      | Agent      |
| 2026-11-17 | Google      | Fixes merged; 15.0.0 pushed again (its deployer's tag removed first) and `15.0` saved from it       | Agent      |
| 2026-11-17 | Google      | Second validation of `15.0`: no image flagged; the test failed on a 404 from /dashboard             | Google     |
| 2026-11-17 | Google      | Tester fixed: it asks for OneUptime by the deployment's own host, not the Service's name            | Agent      |
| 2026-11-17 | Microsoft   | The live listing keeps "OneUptime Enterprise (self-hosted)": the maintainer's choice                | Maintainer |
| 2026-11-17 | AWS         | Bank account verification in review: the bank statement is uploaded                                 | Maintainer |
| 2026-11-17 | AWS         | Case 00966062 escalated: remove the placeholder version, or name the broken URL                     | Agent      |
| 2026-11-18 | Google      | Tester fix merged; 15.0.0 pushed a third time (its deployer's tag removed first), `15.0` saved      | Agent      |
| 2026-11-18 | Google      | Third validation of `15.0` passed: the test deployment and the vulnerability scan                   | Google     |
| 2026-11-18 | Google      | Container images review submitted, with the maintainer's go-ahead                                   | Agent      |
| 2026-11-18 | Google      | Product details review of `oneuptime-enterprise` approved                                           | Google     |
| 2026-11-19 | Google      | Pricing reviewed: in Google's automatic validation, active on 20 November if valid                  | Google     |
| 2026-11-20 | Google      | Pricing of `enterprise` approved                                                                    | Google     |
| 2026-11-20 | Google      | Container images review approved: the product is Ready to publish                                   | Google     |
| 2026-11-20 | Google      | Case 77498377: Google asks to verify the usage reporting with a test deployment first               | Google     |
| 2026-11-20 | Google      | Asked on case 77498377: direct reporting or the UBB agent, the guide, which report, the label       | Agent      |
| 2026-11-20 | Google      | Google: direct reporting accepted, UBB agent recommended; label on the test cluster                 | Google     |
| 2026-11-20 | Google      | Test cluster `oneuptime-marketplace-test` created with the label, with the maintainer's go-ahead    | Agent      |
| 2026-11-20 | Google      | Test orders cancelled in seconds: procurement had no role on the service; granted, then active      | Agent      |
| 2026-11-20 | Google      | The preview's deployer pulled from gcr.io, which has no images: pointed at Artifact Registry        | Agent      |
| 2026-11-20 | Google      | Test install up; first hourly report accepted (0 user-hours, before its admin signed up)            | Agent      |
| 2026-11-20 | Google      | Billing export to BigQuery and Producer Portal's reports export turned on                           | Agent      |
| 2026-11-20 | Google      | Answered case 77498377: the test reports; logs, billing rows and Insights follow in a day           | Agent      |
| 2026-11-23 | Google      | Google: published deployments pull from Producer Portal's repository, copied on Publish             | Google     |
| 2026-11-24 | Google      | Evidence sent on case 77498377 as CSV: pushed, billed and Insights hours match per day              | Agent      |
| 2026-11-24 | Google      | Published, with the maintainer's go-ahead: Published but not visible; images copied                 | Agent      |
| 2026-11-24 | Google      | Asked on case 77498377 to make the listing public                                                   | Agent      |
| 2026-11-24 | Google      | Google asked on case 77498377 for screenshots and the listing's icon in `application.yaml`          | Google     |
| 2026-11-24 | Google      | Icon added to the Application (#10988); 15.0.0's deployer pushed again by hand with it              | Agent      |
| 2026-11-24 | Google      | Screenshots sent on case 77498377: every component green, the cluster's label, the icon             | Agent      |
| 2026-11-24 | Google      | Release 15.0 saved at the new digest, cancelling its approval; validation failed on 3 new CVEs      | Agent      |
| 2026-11-24 | Google      | Asked on case 77498377 how to proceed: two Go CVEs have no fixed build (deployer_helm, kubectl)     | Agent      |
| 2026-11-24 | Google      | ClickHouse labelled with the app's name in the Google edition (#11018), from after 17.2.0           | Agent      |
| 2026-11-24 | Google      | Google offered on case 77498377 to request an exception for the blocking CVEs, and asked for them   | Google     |
| 2026-11-25 | Google      | 15.0.0's nginx image given nginx 1.30.7 by hand (CVE-2026-97205); validation run again with Retry   | Agent      |
| 2026-11-25 | Google      | Blocking CVEs sent on case 77498377: CVE-2026-97040 in the deployer and the runner; nginx fixed     | Agent      |
| 2026-11-25 | Google      | Validation run again: nginx cleared; only CVE-2026-97040 left, in the deployer and the runner       | Google     |
| 2026-11-25 | Google      | The rerun's result sent on case 77498377 as a follow-up (operation 15730a2a5351c280)                | Agent      |
| 2026-11-25 | Google      | Google raised the exception for CVE-2026-97040 with its engineering team (case 77498377)            | Google     |
| 2026-11-25 | Google      | Security notice: fix CVE-2026-97040 and CVE-2026-97205 in the published images by 2026-12-23        | Google     |
| 2026-11-27 | Google      | The deployer swaps deployer_helm's kubectl for v1.37.3 (#11336); the runner pins v1.36.7 (#11350)   | Agent      |
| 2026-11-27 | Google      | 15.0.0's runner and deployer given kubectl built with Go 1.26.11 by hand (CVE-2026-97040)           | Agent      |
| 2026-11-28 | Google      | Release 15.0 saved at the new deployer: validation passed; submitted, with the go-ahead             | Agent      |
| 2026-11-28 | Google      | Told on case 77498377: no exception needed; release 15.0 answers the security notice                | Agent      |
| 2026-11-30 | Google      | Google (case 77498377): still waiting on its engineering team about the CVE exception               | Google     |
| 2026-11-30 | Google      | Told case 77498377 again: no exception needed; asked about the review, visibility, usage, upgrades  | Agent      |
| 2026-11-30 | Microsoft   | 18.0.0 refused: the request listed only it, and "Previously published bundles cannot be removed"    | Microsoft  |
| 2026-12-01 | Google      | Release 15.0 approved; the Partner Engineer: Publish, then make the listing public ourselves        | Google     |
| 2026-12-01 | Google      | Sales lead management on (`sales@`); Essential Contacts: `support@` on every category               | Agent      |
| 2026-12-01 | Google      | Published again, with the go-ahead; made public (`allUsers` Service Consumer on the service)        | Agent      |
| 2026-12-01 | Google      | Listing seen public from an account outside the project; the website and buyer guide link it        | Agent      |
| 2026-12-01 | Google      | Test cleaned up (go-ahead): namespace, then cluster deleted; no disk or load balancer left          | Agent      |
| 2026-12-01 | Google      | Test order 2bcd6e6e cancelled in Your orders (go-ahead): the test account has no active order       | Agent      |
| 2026-12-01 | Microsoft   | The bundle update sends the plan's whole list: published bundles kept, new one added; not run yet   | Agent      |
| 2026-12-01 | Microsoft   | Requests moved to the GA API, 2026-11-01: no `payloadType`, a publish names modules; not run yet    | Agent      |
| 2026-11-30 | AWS         | 18.0.0 added by the Marketplace Release workflow (fntgi1wd72pitxqszq7s5b2i); AWS took it            | Maintainer |
| 2026-12-03 | AWS         | Case 00966062: the placeholder is no link; one of 18.0.0's commit links answers 502                 | AWS        |
| 2026-12-03 | AWS         | 18.0.0's notes keep their words and link only the release (1ahd63p3of7zbjb4xfsd79tun)               | Agent      |
| 2026-12-03 | AWS         | The workflow gives every version such notes: GitHub's commit pages answer 502 now and then          | Agent      |
| 2026-12-03 | AWS         | No full stop after the description's demo link: /demo. is a 404 (91seydvyf4src3bcp7fbbumns)         | Agent      |
| 2026-12-03 | AWS         | Partner Central's custom metering check passes Verify: AWS has a MeterUsage call for `users`        | Agent      |
| 2026-12-03 | AWS         | $0 test private offer (c5icae9jjbusia4910t849pf2) to ours and AWS's five accounts, go-ahead         | Agent      |
| 2026-12-03 | AWS         | `users` at USD 0.10 on offer-nazez256wqin4 (5p1j511ntb46p8sw9k2ckk224), with the go-ahead           | Agent      |
| 2026-12-03 | AWS         | Published for review, with the go-ahead (bhvndj72wxlf5insgyav9tt9k): 3 to 5 business days           | Agent      |
| 2026-12-04 | AWS         | Listing published and public (`prodview-zbaj5q6cglvdw`)                                             | AWS        |
| 2026-12-16 | AWS         | EKS add-on: the agent (`oneuptime/agent`) is one image, in a repository `agent` not yet added       | Agent      |
| 2026-12-21 | AWS         | Legacy version `14.0.76` restricted (`z5vxfuua1kkjxvihoz1gfmc1`) after `ContainerSecurity@3.0` notice; website and buyer guide link `prodview-zbaj5q6cglvdw` | Agent      |

## Notes for agents driving the browser

- Work in the maintainer's own signed-in sessions. Never create seller
  accounts, and never type passwords, tax IDs, bank details or card numbers:
  stop and ask the maintainer to do those steps.
- Never accept agreements, set or change a price, or press **Submit**,
  **Review and publish**, **Go live**, **Update visibility** or **Submit for
  review** without the maintainer's go-ahead for that exact action, in chat.
- Portal pages lose unsaved text when you leave them; save each page before
  moving on.
- Uploads (logos, screenshots) may need a person: save the files where they
  can reach them and ask.
- Google's onboarding runs through Partner Support Desk cases, by email (the
  case number in brackets opens the subject). A case that asks for something
  waits for an answer and closes by itself after a few reminders: answer each
  in its own thread, so the quoted case reference (`[ref:…:ref]`) files the
  answer on the case, and add it to [History](#history). In Gmail, make sure
  the cursor is in the reply's body, not the Help me write box under it,
  before typing.
- In Producer Portal, a list with checkboxes (categories, metrics) applies
  only with its **OK** button: Escape cancels it. After **Save**, wait a few
  seconds and reload to check: a page left right after saving can lose it.
  The plan's structure saves only once the listing is saved, the tax answers
  only once every question shown has one, and the browser cannot upload
  files: the maintainer uploads the logo. Each review's **Submit** sits at
  the end of its section (Pricing's only after **Next** on its last tab), and
  editing a section under review cancels its review.
