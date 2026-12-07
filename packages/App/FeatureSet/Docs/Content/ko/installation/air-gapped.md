# 에어갭 설치

인터넷으로 가는 경로가 없는 Kubernetes 클러스터에, 또는 [Docker Compose](#docker-compose)로 단독 서버에 OneUptime을 설치합니다. 릴리스의 이미지와 서명된 Helm 차트를 반입하고, 차트가 자체 레지스트리를 가리키게 하고, Enterprise Edition의 라이선스를 오프라인으로 활성화합니다. 이미지와 차트는 다른 모든 설치와 같으며, 에어갭 전용 에디션은 따로 없습니다.

:::cards
- [릴리스 반입하기](#릴리스-반입하기): 스크립트 하나가 모든 이미지와 차트를 저장하고, 자체 레지스트리에 불러옵니다.
- [자체 레지스트리에서 설치하기](#자체-레지스트리에서-설치하기): 차트가 내부를 가리키게 하는 값입니다.
- [Enterprise Edition 라이선스를 오프라인으로 활성화하기](#enterprise-edition-라이선스를-오프라인으로-활성화하기): 설치 안에서 검증되는 서명된 토큰입니다.
- [여전히 외부로 나가는 연결](#여전히-외부로-나가는-연결): 남은 모든 연결과, 그 대신 사용할 것입니다.
- [Docker Compose](#docker-compose): 번들이나 자체 레지스트리에서 단일 서버를 설치하고 업데이트합니다.
:::

## 시작하기 전에

- **인터넷에 연결된 머신**: [Helm 3](https://helm.sh/docs/intro/install/), 그리고 이미지를 복사할 `crane`, `skopeo`, `docker` 중 하나가 있어야 합니다.
- **에어갭 안의 레지스트리**: 클러스터가 이미지를 가져오는 곳입니다. 자격 증명을 요구한다면 그 레지스트리용 Kubernetes pull secret도 필요합니다.
- **에어갭 안의 머신**: 그 레지스트리에 닿아야 하며, 같은 이미지 도구와 클러스터용 `helm`, `kubectl`이 있어야 합니다.

## 릴리스 반입하기

:::steps
### 스크립트 내려받기

인터넷에 연결된 머신에서 스크립트를 내려받으세요. OneUptime Cloud를 포함해 모든 OneUptime이 이 스크립트를 제공합니다:

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### 릴리스가 실행하는 이미지 확인하기

```bash
bash air-gap.sh images --version 14.0.102
```

릴리스의 차트를 내려받고, 그 차트가 실행하는 모든 이미지를 출력합니다. OneUptime 자체 이미지와, 차트가 배포하는 PostgreSQL, ClickHouse, Valkey 이미지입니다. `--values values.yaml`을 추가하면 PgBouncer, vLLM, 데이터베이스 오퍼레이터처럼 값으로 켠 구성 요소의 이미지도 나열되며, Enterprise Edition이라면 `--edition enterprise`를 추가하세요.

### 서명 확인하기

아직 Sigstore에 연결할 수 있을 때, 각 이미지와 차트가 OneUptime이 게시한 것인지 확인하세요. [공급망 보안](/docs/self-hosted/supply-chain-security)을 참고하세요.

### 번들 저장하기

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

`oneuptime-air-gap-14.0.102` 폴더를 만듭니다. 파일로 저장한 모든 이미지, 서명과 함께 있는 차트, 설치가 실행된 뒤 설치를 확인하는 `diagnose.sh`, 모든 파일의 체크섬인 `SHA256SUMS`가 들어 있습니다. `linux/amd64` 이미지를 저장하며, Arm 클러스터라면 `--platform linux/arm64`를 추가하세요.

### 폴더 반입하기

네트워크가 허용하는 방법으로 폴더 전체를 에어갭 안으로 복사하세요. 폴더 안의 어떤 것도 반대편에서 인터넷을 필요로 하지 않습니다.

### 레지스트리에 푸시하기

에어갭 안의 머신에서:

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

먼저 모든 파일을 `SHA256SUMS`와 대조하고, 하나라도 다르면 아무것도 푸시하지 않고 멈춥니다. 그런 다음 모든 이미지를 같은 이름과 태그로 자체 레지스트리 아래에 푸시하고, 차트가 그 레지스트리를 가리키게 하는 값을 출력합니다. `crane`이나 `skopeo`가 신뢰하지 않는 인증서를 쓰는 레지스트리에 연결해야 한다면 `--insecure`를 추가하세요.
:::

## 자체 레지스트리에서 설치하기

다음 값은 설정 하나, `global.imageRegistry`로 모든 이미지를 자체 레지스트리로 옮기고, OneUptime이 스스로 맺는 각 연결을 끕니다:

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

| 설정 | 하는 일 |
| --- | --- |
| `global.imageRegistry` | OneUptime의 이미지(차트의 kubectl Job도 실행하는 Runner의 이미지 포함)와 PostgreSQL, ClickHouse, Valkey, PgBouncer, vLLM 이미지를 `air-gap.sh push`가 사용한 이름으로 자체 레지스트리에서 가져옵니다. |
| `image.tag` | 반입한 릴리스로 고정합니다. |
| `imagePullSecrets` | 차트가 실행하는 모든 파드에 자체 레지스트리의 pull secret을 줍니다. |
| `updateCheck.disabled` | 새 릴리스와 보안 권고를 GitHub API로 확인하는 일일 확인을 멈춥니다. [업데이트 및 보안 확인](/docs/self-hosted/update-checks)을 참고하세요. |
| `instanceCheckIn.disabled` | `oneuptime.com`에 하는 일일 체크인과, 가입 양식이 그곳의 릴리스 이메일 수신을 제안하는 것을 멈춥니다. |
| `dnsConfig.nameservers` | 프로브가 대신 사용하는 공용 리졸버를 빼서, 모든 조회가 자체 DNS에 머무르게 합니다. |
| `probes.one.allowPrivateNetworkMonitors`, `webhooks.allowPrivateNetwork` | 모니터와 웹훅이 사설 주소에 닿게 합니다. 에어갭 안의 주소는 모두 사설 주소입니다. [프라이빗 네트워크 접근](/docs/self-hosted/private-network-access)을 참고하세요. |

Enterprise Edition이라면 `image` 아래에 `type: enterprise-edition`을 추가하세요. 그런 다음 번들 안의 차트로 설치하세요:

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> `global.imageRegistry`는 CloudNativePG의 `ghcr.io/cloudnative-pg/postgresql`처럼 이름에 이미 레지스트리가 들어 있는 이미지는 그대로 둡니다. `air-gap.sh push`가 이런 이미지를 나열하므로, `postgresOperator.cnpg.imageName`처럼 각 이미지를 지정하는 값을 자체 레지스트리에 있는 사본으로 설정하세요. 차트가 설치할 수 있는 오퍼레이터(KEDA, CloudNativePG, Altinity의 ClickHouse 오퍼레이터)는 각자의 값에서 레지스트리를 가져옵니다.

## Enterprise Edition 라이선스를 오프라인으로 활성화하기

외부로 나가는 경로가 없는 Enterprise Edition 설치는 라이선스 키 대신 서명된 라이선스 토큰으로 활성화합니다. 마스터 관리자가 **Admin Dashboard > 설정 > 라이선스**에서 **인스턴스 ID**를 읽으면, OneUptime이 그 인스턴스용 토큰을 발급합니다. 설치는 릴리스에 내장된 서명 키로 토큰을 검증하며, OneUptime에 연결하지 않습니다. [오프라인 활성화](/docs/self-hosted/enterprise#오프라인-활성화네트워크와-분리된-설치)를 참고하세요.

## 업그레이드

업그레이드도 같은 경로를 거칩니다. 다음 릴리스의 번들을 `air-gap.sh save --version`으로 저장해 반입하고 푸시한 다음 `image.tag`를 바꾸고, 새 차트로 `helm upgrade`를 실행하기 전에 [업그레이드](/docs/installation/upgrading)에서 그 릴리스의 노트를 읽으세요. 차트는 클러스터 안에서 자체 Job으로 데이터베이스 마이그레이션을 실행합니다.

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

남은 연결은 [여전히 외부로 나가는 연결](#여전히-외부로-나가는-연결) 아래에 있는 것들입니다. 그 설정도 `config.env`에 있습니다. MCP 로그인에는 `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true`, 직접 운영하는 ClamAV 데몬에는 `CLAMAV_HOST`를 쓰세요.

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

## 여전히 외부로 나가는 연결

위의 값을 쓰면 OneUptime은 스스로 네트워크 밖으로 연결하지 않습니다. 남은 것은 누군가 설정하거나 사용할 때만 외부로 연결합니다:

| 연결 | 언제 | 에어갭 안에서 |
| --- | --- | --- |
| 모바일 앱 푸시 | 누군가 이 서버의 OneUptime 모바일 앱에 로그인할 때: 푸시는 `oneuptime.com`에 있는 OneUptime의 푸시 릴레이를 거치거나, 자체 토큰으로 Expo를 거칩니다. | 대신 이메일, 웹훅 또는 네트워크 안의 채팅 서버로 사람들을 호출하세요. [푸시 알림](/docs/self-hosted/push-notifications)을 참고하세요. |
| DNS 모니터의 DNSSEC 확인 | 자체 DNS 서버가 없는 DNS 모니터는 `8.8.8.8`을 상대로 DNSSEC를 확인합니다. | 각 DNS 모니터에 자체 DNS 서버를 지정하세요. |
| 도메인 모니터 | IANA를 통해 찾은 레지스트리의 RDAP 서버에서 등록 데이터를 읽습니다. | 도메인 모니터를 쓰지 마세요. |
| MCP 로그인 | 메타데이터를 주소로 지정하는 MCP 클라이언트는 그 주소에서 메타데이터를 읽어 옵니다. | `mcpOAuth.disableClientIdMetadataDocuments: true`를 설정하세요. |
| 인증서 | `ssl.provision`을 켜면 설치가 자체 주소용 인증서를 Let's Encrypt에서 주문하며, 업로드된 인증서가 없는 상태 페이지의 자체 도메인용 인증서도 주문합니다. | 자체 주소는 `ssl.certificate.existingSecret`의 직접 준비한 인증서로 제공하고([직접 준비한 인증서 사용](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate) 참고), 각 상태 페이지의 도메인용 인증서를 업로드하세요. |
| 악성 코드 검사 | `clamav.enabled`를 켜면 차트의 ClamAV가 시작할 때 `database.clamav.net`에서 시그니처를 내려받고 최신 상태로 유지합니다. | 차트의 ClamAV에는 아직 시그니처 미러 설정이 없습니다. 에어갭 안의 미러로 최신 상태를 유지하는 자체 ClamAV 데몬을 실행하고, `clamav.host`를 그 주소로 설정하세요. |
| 통합 | 이메일, SMS와 통화, Slack과 Microsoft Teams, 호스팅되는 AI 모델: 각각 설정한 뒤에만 연결합니다. | 자체 메일 서버, [SMS 및 통화 게이트웨이](/docs/self-hosted/sms-and-call-gateway), [직접 실행하는 모델](/docs/ai/llm-provider)을 사용하세요. |

[네트워크 밖으로 나가는 연결](/docs/self-hosted/architecture#네트워크-밖으로-나가는-연결)은 자체 호스팅 설치가 맺는 모든 연결을 각각의 페이지와 함께 나열합니다.

## 문제 해결

:::details push가 "does not match SHA256SUMS"로 멈출 때
파일이 옮겨지는 도중에 바뀌었습니다. 폴더를 다시 복사하세요. `push`는 모든 파일이 일치할 때까지 아무것도 푸시하지 않습니다. `load`와 `npm run update`도 이미지를 불러오거나 파일을 바꾸기 전에 같은 방식으로 멈춥니다.
:::

:::details 파드가 ImagePullBackOff 상태에 머무를 때
`imagePullSecrets`가 릴리스의 네임스페이스에 있는 시크릿을 지정하는지, `kubectl describe pod`에 자체 레지스트리 아래의 이미지가 나오는지 확인하세요. 여전히 다른 레지스트리를 지정하는 이미지는 `global.imageRegistry`가 그대로 두는 이미지입니다. [자체 레지스트리에서 설치하기](#자체-레지스트리에서-설치하기) 아래의 노트를 참고하세요.
:::

:::details 그 밖의 문제가 있을 때
클러스터에 연결되는 `kubectl`이 있는 컴퓨터에서 번들의 `diagnose.sh`를 실행하세요: `bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`. 파드, 데이터베이스, 사람들이 여는 주소를 확인하고 무엇을 고칠지 알려 줍니다. [설치 확인하기](/docs/installation/kubernetes#설치-확인하기)를 참고하세요.
:::

## 다음 단계

:::cards
- [공급망 보안](/docs/self-hosted/supply-chain-security): 반입하기 전에 모든 이미지와 차트를 확인합니다.
- [보안 강화 가이드](/docs/self-hosted/hardening): 규제를 받는 네트워크에 맞게 설치를 잠급니다.
- [NIST SP 800-53 통제 매핑](/docs/self-hosted/nist-800-53): OneUptime이 다루는 것과, 직접 맡아야 하는 것입니다.
- [엔터프라이즈 에디션](/docs/self-hosted/enterprise): 에디션, 라이선스, 오프라인 활성화를 다룹니다.
:::
