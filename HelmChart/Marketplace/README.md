# Marketplace editions of the OneUptime chart

Self-hosted OneUptime Enterprise, sold as a Kubernetes application on three
cloud marketplaces and billed per user by the hour through each of them:

| Marketplace              | Product                                                   | Billing                                                          | Built here                                                                                                           |
| ------------------------ | --------------------------------------------------------- | ---------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------- |
| AWS Marketplace          | Container product, Helm chart delivery on Amazon EKS      | MeterUsage, dimension `users`, signed with IRSA                  | the chart, for `helm push` to the product's Marketplace ECR                                                          |
| Microsoft Marketplace    | Azure Container offer, Kubernetes application plan on AKS | custom meter `users`, sent with the extension's managed identity | the CNAB layout (`manifest.yaml`, `createUIDefinition.json`, `mainTemplate.json`, chart) for `container-package-app` |
| Google Cloud Marketplace | Kubernetes app on GKE                                     | Service Control metric `users`, with the reporting secret        | the deployer image's build context (`Dockerfile`, `schema.yaml`, chart, tester)                                      |

One more product is not OneUptime Enterprise: the free Kubernetes agent
(`HelmChart/Public/kubernetes-agent`) as an **Amazon EKS add-on** on AWS
Marketplace (`aws-eks-addon`), which buyers add from the EKS console. Nothing
in it is billed; it is built, pushed and added here the same way.

The billing itself is the Enterprise Edition's usage job
(`ee/Rust/ou-ee`): every 15 minutes it notes how many users the
installation has, reports each hour to the marketplace at the most users seen,
and the marketplace accepting the reports is what licenses the Enterprise
features - no license key.

## Files

| File                       | What it is                                                                                                                                                                                                                                                                                              |
| -------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `build.py`                 | Builds one edition: `python3 build.py --marketplace aws\|azure\|google-cloud\|aws-eks-addon --version X.Y.Z --out DIR`                                                                                                                                                                                  |
| `images.json`              | The images every edition ships, by the key the chart resolves them by, with the third-party versions pinned                                                                                                                                                                                             |
| `editions.json`            | Each marketplace's registry and its own settings. Replace a placeholder as soon as the portal shows the real value                                                                                                                                                                                      |
| `mirror-images.sh`         | Copies an edition's images into its marketplace's registry (`crane`), and builds the ones `BUILT_IMAGES` in `build.py` names (Docker Buildx): third-party Alpine datastores refreshed with `apk upgrade --no-cache` on Microsoft and Google Cloud (`alpine-upgrade.Dockerfile`), and PostgreSQL without `gosu` on Google Cloud (`google-cloud/postgres.Dockerfile`) |
| `alpine-upgrade.Dockerfile`| Shared Dockerfile (`apk upgrade --no-cache`) used when mirroring third-party Alpine datastore images to Microsoft and Google Cloud |
| `azure/`                   | The CNAB manifest template, the Azure portal's create experience and the ARM template                                                                                                                                                                                                                   |
| `google-cloud/`            | The deployer's Dockerfile (`deployer.Dockerfile`, written out as `Dockerfile`), `schema.yaml`, the `Application` resource and its icon (`logo.png`), the tester, PostgreSQL's Dockerfile (`postgres.Dockerfile`), and the [user guide](google-cloud/README.md) Google's review requires                 |
| `test_build.py`            | Unit tests of `build.py`                                                                                                                                                                                                                                                                                |
| `aws-eks-addon/`           | The Kubernetes agent's EKS add-on: `delivery-option.json` (the add-on's name, type, namespace, Kubernetes versions and texts), `images.json` (the agent's images, read from its chart) and `configuration-schema.json` (what a buyer may set, shipped as `aws_mp_configuration_schema.json`)            |
| `aws/delivery-option.json` | The Helm delivery option every AWS version gets (title, description, usage instructions, override parameters)                                                                                                                                                                                           |
| `automation/`              | The release automation: `release_plan.py` (what a run does), `aws_catalog.py` (AWS Catalog API), `partner_center.py` (Microsoft's Product Ingestion API), `google_cloud_release.py` (what to add in Producer Portal), `ci_setup.py` (the one-time setup of the clouds and GitHub), and their unit tests |

The chart tests' `marketplace` suite (`bash HelmChart/Tests/run.sh marketplace`)
runs the unit tests, builds every edition from the charts as they are now, and
renders and checks each one the way its marketplace does at submission (the
EKS add-on with AWS's own `helm template`, for every Kubernetes version it
names). It also builds what the release workflow would send - the AWS change
sets, the Partner Center request, the Google steps - and checks the setup
scripts parse.

## Releases

[`.github/workflows/marketplace-release.yml`](../../.github/workflows/marketplace-release.yml)
ships the newest OneUptime release to the three marketplaces, and the EKS
add-on, every Monday once `MARKETPLACE_RELEASES` is enabled: it tests the
released charts, asks each marketplace whether it has the release already (one
that has it is left alone), pushes each ready edition to its marketplace's
registry, and - after a maintainer approves the run's publishing jobs - adds
the AWS version, publishes the Microsoft offer to preview, and adds the EKS
add-on's version for testing (never while another is still being published or
tested). Google's version is added in Producer Portal by hand, from the run's
summary. Run it by hand for a dry run (the default), a release that should not
wait for Monday, one marketplace or another release, or to put a Microsoft
preview live (`azure-go-live`).

How to release, test and submit each edition - and which steps only a
maintainer may take - is in the runbook:
[self-hosted-marketplace.md](../../Docs/releasing/self-hosted-marketplace.md).
