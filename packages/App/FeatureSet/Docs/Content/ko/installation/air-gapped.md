# Air-Gapped Installation

인터넷으로 가는 경로가 없는 Kubernetes 클러스터에, 또는 [Docker Compose](#docker-compose)로 단독 서버에 OneUptime을 설치합니다. 릴리스의 이미지와 서명된 Helm 차트를 반입하고, 차트가 자체 레지스트리를 가리키게 하고, Enterprise Edition의 라이선스를 오프라인으로 활성화합니다. 이미지와 차트는 다른 모든 설치와 같으며, 에어갭 전용 에디션은 따로 없습니다.

:::cards
- [Bring the release across](#bring-the-release-across): One script saves every image and the chart, and loads them into your registry.
- [Install from your registry](#install-from-your-registry): The values that point the chart inward.
- [License the Enterprise Edition offline](#license-the-enterprise-edition-offline): A signed token, verified inside the install.
- [What still reaches out](#what-still-reaches-out): Every connection left, and what to use instead.
- [Docker Compose](#docker-compose): 번들이나 자체 레지스트리에서 단일 서버를 설치하고 업데이트합니다.
:::

## Before you begin

- **A connected machine** that reaches the internet, with [Helm 3](https://helm.sh/docs/intro/install/) and one of `crane`, `skopeo` or `docker` to copy images.
- **A registry inside the gap** that your cluster pulls from, and a Kubernetes pull secret for it if it asks for credentials.
- **A machine inside the gap** that reaches that registry, with the same image tool, and `helm` and `kubectl` for the cluster.

## Bring the release across

:::steps
### Download the script

On the connected machine, download the script every OneUptime serves, OneUptime Cloud among them:

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### See what the release runs

```bash
bash air-gap.sh images --version 14.0.102
```

It downloads the release's chart and prints every image it runs: OneUptime's own, and the PostgreSQL, ClickHouse and Valkey images the chart deploys. Add `--values values.yaml` so the images of anything your values turn on, such as PgBouncer, vLLM or the database operators, are listed too, and `--edition enterprise` for the Enterprise Edition.

### Check the signatures

While Sigstore can still be reached, check that each image and the chart are the ones OneUptime published: see [Supply Chain Security](/docs/self-hosted/supply-chain-security).

### Save the bundle

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

`oneuptime-air-gap-14.0.102` 폴더를 만듭니다. 파일로 저장한 모든 이미지, 서명과 함께 있는 차트, 설치가 실행된 뒤 설치를 확인하는 `diagnose.sh`, 모든 파일의 체크섬인 `SHA256SUMS`가 들어 있습니다. `linux/amd64` 이미지를 저장하며, Arm 클러스터라면 `--platform linux/arm64`를 추가하세요.

### Carry the folder across

Copy the whole folder into the gap, the way your network allows. Nothing in it needs the internet on the other side.

### Push it into your registry

On the machine inside the gap:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

It checks every file against `SHA256SUMS` first and stops, pushing nothing, if one differs. Then it pushes every image under your registry with the same name and tag, and prints the values that point the chart at it. Add `--insecure` if `crane` or `skopeo` should reach a registry with a certificate they do not trust.
:::

## Install from your registry

These values move every image to your registry with one setting, `global.imageRegistry`, and turn off each connection OneUptime makes on its own:

```yaml title="values.yaml"
global:
  imageRegistry: registry.example.com
image:
  tag: "14.0.102"
imagePullSecrets:
  - name: internal-registry
updateCheck:
  disabled: true
instanceCheckIn:
  disabled: true
dnsConfig:
  nameservers: []
probes:
  one:
    allowPrivateNetworkMonitors: true
webhooks:
  allowPrivateNetwork: true
```

| Setting | What it does |
| --- | --- |
| `global.imageRegistry` | OneUptime의 이미지(차트의 kubectl Job도 실행하는 Runner의 이미지 포함)와 PostgreSQL, ClickHouse, Valkey, PgBouncer, vLLM 이미지를 `air-gap.sh push`가 사용한 이름으로 자체 레지스트리에서 가져옵니다. |
| `image.tag` | Pins the release you carried across. |
| `imagePullSecrets` | Gives every pod the chart runs the pull secret for your registry. |
| `updateCheck.disabled` | Stops the daily check for new releases and security advisories against GitHub's API. See [Update and Security Checks](/docs/self-hosted/update-checks). |
| `instanceCheckIn.disabled` | Stops the daily check-in with `oneuptime.com`, and the sign-up form's offer of release emails from it. |
| `dnsConfig.nameservers` | Leaves out the public resolvers probes fall back to, so every lookup stays on your own DNS. |
| `probes.one.allowPrivateNetworkMonitors`, `webhooks.allowPrivateNetwork` | Lets monitors and webhooks reach private addresses, which every address inside the gap is. See [Private Network Access](/docs/self-hosted/private-network-access). |

For the Enterprise Edition, add `type: enterprise-edition` under `image`. Then install from the chart in the bundle:

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> `global.imageRegistry` leaves an image whose name already includes a registry as it is, such as CloudNativePG's `ghcr.io/cloudnative-pg/postgresql`. `air-gap.sh push` lists those images: set the value that names each one, such as `postgresOperator.cnpg.imageName`, to its copy in your registry. The operators the chart can install (KEDA, CloudNativePG and Altinity's ClickHouse operator) take their registry from their own values.

## License the Enterprise Edition offline

An Enterprise Edition install with no route out activates with a signed license token instead of a license key. A master admin reads the **instance ID** on **Admin Dashboard > Settings > License**, and OneUptime issues a token for that instance. The install verifies the token against the signing keys built into the release and never contacts OneUptime. See [Offline activation](/docs/self-hosted/enterprise#오프라인-활성화네트워크와-분리된-설치).

## Upgrade

Upgrades take the same path. Save the next release's bundle with `air-gap.sh save --version`, carry it across, push it, change `image.tag`, and read that release's notes in [Upgrading](/docs/installation/upgrading) before you run `helm upgrade` with the new chart. The chart runs the database migrations in a job of its own, inside your cluster.

## Docker Compose

[Docker Compose](/docs/installation/docker-compose)로 OneUptime을 실행하는 서버는 각 릴리스를 자체 번들로 반입합니다. 번들에는 compose 파일이 실행하는 모든 이미지(데이터베이스와 백업의 이미지 포함)와, `npm start`와 `npm run update`가 실행하는 릴리스의 파일이 들어 있습니다. 같은 스크립트가 인터넷에 연결된 머신에서 번들을 저장하고 서버에서 불러옵니다. 연결된 머신에는 Helm이 아니라 git과 이미지 도구가 필요하며, 서버에는 모든 Docker Compose 설치에 필요한 것, 곧 Docker Compose가 포함된 Docker, git, Node.js가 필요합니다.

:::steps
### 릴리스 저장하기

인터넷에 연결된 머신에서:

```bash
bash air-gap.sh save --compose --version 14.0.102
```

`oneuptime-air-gap-14.0.102` 폴더를 만듭니다. 파일로 저장한 모든 이미지, 그 릴리스 하나만 담은 git 저장소 형태의 릴리스 파일, `SHA256SUMS`가 들어 있습니다. Enterprise Edition이라면 `--edition enterprise`를, Arm 서버라면 `--platform linux/arm64`를 추가하세요. `--source`를 주면 GitHub 대신 직접 가진 OneUptime 저장소 사본에서 릴리스의 파일을 가져옵니다.

### 반입하기

네트워크가 허용하는 방법으로 폴더 전체를 서버에 복사하세요.

### 설치하기

서버에서:

```bash
bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime
```

먼저 모든 파일을 `SHA256SUMS`와 대조하고, 하나라도 다르면 아무것도 바꾸지 않고 멈춥니다. 그다음 compose 파일이 실행하는 이름으로 모든 이미지를 Docker에 불러오고, 릴리스의 파일을 새 폴더 `oneuptime`에 체크아웃하고, `APP_TAG`를 그 릴리스로 설정한 `config.env`를 작성합니다. 거기에 `HOST`와 아래 설정을 지정한 다음 OneUptime을 시작하세요: `cd oneuptime && npm start`.
:::

`config.env`의 다음 설정은 위의 차트 값처럼 OneUptime이 스스로 맺는 각 연결을 끕니다:

```bash title="config.env"
DISABLE_UPDATE_CHECK=true
DISABLE_INSTANCE_CHECK_IN=true
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
```

남은 연결은 [What still reaches out](#what-still-reaches-out) 아래에 있는 것들입니다. 그 설정도 `config.env`에 있습니다. MCP 로그인에는 `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true`, 직접 운영하는 ClamAV 데몬에는 `CLAMAV_HOST`를 쓰세요.

### 번들로 업데이트하기

다음 릴리스도 같은 방법으로 저장해 그 폴더를 반입한 다음, 설치 폴더에서 실행하세요:

```bash
ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update
```

`npm run update`는 무엇이든 바꾸기 전에 번들의 모든 파일을 `SHA256SUMS`와 대조하고, 번들에 이 설치가 실행하는 에디션이 이 서버의 프로세서용으로 들어 있는지 확인합니다. 그런 다음 모든 업데이트가 거치는 확인(메이저 버전 보호, 백업, 디스크 여유 공간)을 거쳐 GitHub 대신 번들에서 릴리스의 파일을 가져옵니다. 파일을 옮기기 전에 이미지를 Docker에 불러오고, `docker compose pull`은 건너뛰며, `APP_TAG`를 그 릴리스로 설정하고 시작합니다. 먼저 [업그레이드](/docs/installation/upgrading)에서 릴리스 노트를 읽고, 메이저 버전을 하나씩, 버전마다 번들 하나로 올리세요. `npm run rollback`도 되돌아갈 릴리스의 번들로 같은 방식으로 되돌립니다: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run rollback`.

`npm run update`가 GitHub에 연결할 수 없고 번들도 없으면 그렇다고 알리고 번들로 업데이트하는 방법을 알려 주며, 아무것도 바꾸지 않습니다.

### 자체 레지스트리 사용하기

대신 에어갭 안의 레지스트리에서 가져오려면 차트와 마찬가지로 번들을 레지스트리에 푸시하세요:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

그런 다음 `config.env`의 `IMAGE_REGISTRY`를 `push`가 출력하는 대로 그 레지스트리로 설정하세요:

```bash title="config.env"
IMAGE_REGISTRY=registry.example.com
```

그러면 Docker Compose가 데이터베이스 이미지를 포함한 모든 이미지를 Docker Hub가 붙인 이름 그대로 그 레지스트리에서 가져옵니다. 예를 들면 `registry.example.com/oneuptime/app:14.0.102`와 `registry.example.com/postgres:15`입니다. `backup.sh`, `restore.sh`, 서버 밖으로 보내는 백업 복사도 자신의 이미지를 그곳에서 가져옵니다. `registry.example.com:5000/oneuptime`처럼 경로가 있는 레지스트리도 같은 방식으로 작동합니다. 비워 두면 이미지는 Docker Hub에서 옵니다.

릴리스의 파일은 여전히 번들로 반입합니다. `ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update`는 번들에서 파일을 가져오고 이미지도 자체 레지스트리의 이름으로 불러오므로, 아무것도 내려받지 않습니다. 에어갭 안에 있는 OneUptime 저장소의 미러를 설치의 `origin`으로 두면, 릴리스를 레지스트리에 푸시한 뒤에는 `npm run update`가 미러에서 파일을 가져오고 레지스트리에서 이미지를 내려받습니다.

## What still reaches out

With the values above, OneUptime makes no connection out of your network on its own. What is left reaches out only when someone sets it up or uses it:

| Connection | When | Inside the gap |
| --- | --- | --- |
| Mobile app push | Someone signs in to the OneUptime mobile app on this server: push goes through OneUptime's push relay at `oneuptime.com`, or Expo with your own token. | Page people by email, webhook or a chat server on your network instead. See [Push Notifications](/docs/self-hosted/push-notifications). |
| DNSSEC checks of DNS monitors | A DNS monitor with no DNS server of its own checks DNSSEC against `8.8.8.8`. | Give each DNS monitor your own DNS server. |
| Domain monitors | They read registration data from the registries' RDAP servers, found through IANA. | Leave domain monitors out. |
| MCP sign-in | An MCP client that names its metadata by an address is read from that address. | Set `mcpOAuth.disableClientIdMetadataDocuments: true`. |
| 인증서 | `ssl.provision`을 켜면 설치가 자체 주소용 인증서를 Let's Encrypt에서 주문하며, 업로드된 인증서가 없는 상태 페이지의 자체 도메인용 인증서도 주문합니다. | 자체 주소는 `ssl.certificate.existingSecret`의 직접 준비한 인증서로 제공하고([직접 준비한 인증서 사용](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate) 참고), 각 상태 페이지의 도메인용 인증서를 업로드하세요. |
| Malware scanning | With `clamav.enabled`, the chart's ClamAV downloads its signatures from `database.clamav.net` when it starts, and keeps them up to date. | The chart's ClamAV has no setting for a signature mirror yet. Run a ClamAV daemon of your own, kept up to date from a mirror inside the gap, and set `clamav.host` to its address. |
| Integrations | Email, SMS and calls, Slack and Microsoft Teams, hosted AI models: each only once you set it up. | Use your own mail server, an [SMS and Call Gateway](/docs/self-hosted/sms-and-call-gateway) and a [model you run](/docs/ai/llm-provider). |

[Connections out of your network](/docs/self-hosted/architecture#네트워크-밖으로-나가는-연결) lists every connection a self-hosted install makes, with the page for each.

## Troubleshooting

:::details push stops with "does not match SHA256SUMS"
파일이 옮겨지는 도중에 바뀌었습니다. 폴더를 다시 복사하세요. `push`는 모든 파일이 일치할 때까지 아무것도 푸시하지 않습니다. `load`와 `npm run update`도 이미지를 불러오거나 파일을 바꾸기 전에 같은 방식으로 멈춥니다.
:::

:::details Pods stay in ImagePullBackOff
Check that `imagePullSecrets` names a secret that exists in the release's namespace, and that `kubectl describe pod` shows an image under your registry. An image that still names another registry is one `global.imageRegistry` leaves as written: see the note under [Install from your registry](#install-from-your-registry).
:::

:::details 그 밖의 문제가 있을 때
클러스터에 연결되는 `kubectl`이 있는 컴퓨터에서 번들의 `diagnose.sh`를 실행하세요: `bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`. 파드, 데이터베이스, 사람들이 여는 주소를 확인하고 무엇을 고칠지 알려 줍니다. [설치 확인하기](/docs/installation/kubernetes#설치-확인하기)를 참고하세요.
:::

## Next steps

:::cards
- [Supply Chain Security](/docs/self-hosted/supply-chain-security): Check every image and the chart before they cross.
- [Hardening Guide](/docs/self-hosted/hardening): Lock the install down for a regulated network.
- [NIST SP 800-53 Control Mapping](/docs/self-hosted/nist-800-53): What OneUptime covers, and what stays yours.
- [Enterprise Edition](/docs/self-hosted/enterprise): Editions, licensing and offline activation.
:::
