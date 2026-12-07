# 보안 강화 가이드

규제를 받는 네트워크나 에어갭 네트워크에 맞게 자체 호스팅 OneUptime을 잠급니다. 컨테이너는 필요한 최소 권한으로 실행하고, 트래픽은 경계 안에 두고, 보안 검토가 요구하는 통제를 켭니다. 각 섹션은 그 일을 하는 설정을 알려 줍니다.

OneUptime용 DISA STIG는 없습니다. 이 가이드는 STIG와 SRG 검토가 Kubernetes의 애플리케이션에 흔히 요구하는 것을 따르며, 요구 사항을 OneUptime이 아니라 플랫폼이 충족하는 경우 그렇다고 알려 줍니다. 인가에 무엇이 필요한지는 평가자가 결정합니다.

:::cards
- [최소 권한](#최소-권한으로-컨테이너-실행하기): 보안 컨텍스트, 그리고 root로 실행되는 컨테이너와 그 이유.
- [네트워크](#트래픽을-경계-안에-두기): 스스로 외부로 나가는 연결 없음, 그리고 네트워크 정책.
- [ID](#로그인할-수-있는-사람-관리하기): 모든 사람의 싱글 사인온, 2단계 인증, 세션 제한.
- [FIPS 140](#암호화와-fips-140): OneUptime 이미지가 사용하는 것과, 검증된 모듈을 두는 곳.
:::

## 최소 권한으로 컨테이너 실행하기

앱, 워커, 텔레메트리 라이터는 이미지의 `node` 사용자, UID 1000으로 실행됩니다. 이를 Kubernetes에 알리고, 쓰지 않는 권한은 빼앗으세요:

```yaml title="values.yaml"
app:
  podSecurityContext:
    runAsNonRoot: true
    runAsUser: 1000
    seccompProfile:
      type: RuntimeDefault
  containerSecurityContext:
    allowPrivilegeEscalation: false
    capabilities:
      drop:
        - ALL
```

`worker`와 `telemetryWriter`를 실행한다면 그 아래에도 같은 값을 설정하세요. 각 서비스는 자체 `podSecurityContext`와 `containerSecurityContext`를 받으며, 최상위 값은 아무것도 설정하지 않은 모든 서비스에 적용됩니다. 먼저 스테이징 클러스터에서 자체 어드미션 정책과 함께 설정을 시험해 보세요.

두 컨테이너는 의도적으로 root로 시작합니다:

| 컨테이너 | 이유 | 제한하는 것 |
| --- | --- | --- |
| 프로브 | 각 합성 브라우저 검사를 권한이 낮은 다른 사용자로 실행하는데, 그 사용자로 전환할 수 있는 것은 root뿐입니다. | 기본값인 `probeContainerSecurityContext`: 권한 상승 없음, 필요한 여섯 가지를 뺀 모든 capability 제거, `RuntimeDefault` seccomp 프로필. |
| 인그레스 게이트웨이(nginx) | 설치를 제공하는 단 하나의 진입점입니다. | 네트워크 정책, 그리고 그 네임스페이스에 적용하는 Kubernetes Pod Security 수준. |

## 트래픽을 경계 안에 두기

- **스스로 외부로 연결하지 않음.** [에어갭 설치](/docs/installation/air-gapped#자체-레지스트리에서-설치하기)의 값을 쓰면, 누군가 통합을 설정하기 전까지 OneUptime은 네트워크 밖으로 연결하지 않습니다. [네트워크 밖으로 나가는 연결](/docs/self-hosted/architecture#네트워크-밖으로-나가는-연결)이 각 연결을 나열합니다.
- **네트워크 정책.** 차트는 `NetworkPolicy`를 만들지 않습니다. 직접 작성하세요. 인그레스 게이트웨이로 들어오는 트래픽만 허용하고, 서비스끼리, 그리고 데이터베이스와 DNS에 닿는 것을 허용하고, 그 밖의 모든 이그레스를 거부하세요. 그런 다음 메일 서버처럼 설정한 통합마다 이그레스를 허용하세요.
- **사설 주소.** 모니터, 웹훅, 워크플로가 네트워크 안에서 어디에 닿을 수 있는지 정하세요. [프라이빗 네트워크 접근](/docs/self-hosted/private-network-access)을 참고하세요.

## 전송 중인 트래픽 암호화하기

- 설치 주소의 TLS는 자체 인증 기관의 인증서로 로드 밸런서나 인그레스에서 종료하세요. 설치는 `ssl.provision`을 켰을 때만 Let's Encrypt에서 인증서를 주문합니다.
- `ssl.skipVerification`은 끈 채로 두세요. 이 값은 설치가 하는 모든 호출의 인증서 검사를 끕니다. 대신 `ssl.trustedCaBundle`로 내부 인증 기관을 신뢰하게 하세요. [자체 인증 기관 신뢰하기](/docs/self-hosted/private-network-access#자체-인증-기관-신뢰하기)를 참고하세요.
- 자체 도메인에 있는 각 상태 페이지의 인증서를 업로드하세요. 인증서가 없으면 설치가 Let's Encrypt에서 주문합니다. [상태 페이지 인증서](/docs/status-pages/branding-and-domains#ssl-인증서)를 참고하세요.

## 몰려드는 방문자 견디기

상태 페이지에는 무언가 다운되어 앱이 가장 바쁠 때 가장 많은 방문자가 몰립니다. 인그레스 게이트웨이가 그 부하를 앱에서 덜어 줍니다:

- **상태 페이지 마이크로 캐시.** 게이트웨이는 모든 사람에게 공개된 상태 페이지에 대해 앱이 응답한 내용을 앱이 허용하는 몇 초 동안 보관하고, 다음 방문자에게는 직접 응답하며, 앱이 다시 시작하거나 실패하는 동안에도 계속 제공합니다. 비공개 페이지, 비밀번호나 싱글 사인온 뒤의 페이지, IP 허용 목록이 있는 페이지는 아무것도 보관하지 않으며, `Authorization` 헤더로 요청한 것도 보관하지 않습니다. 단 하나의 예외는 링크가 있는 누구나 볼 수 있는 페이지의 임베드된 상태 배지입니다. 끈 배지나 토큰을 다시 생성한 배지도 최대 3분 동안 이전 링크에서 계속 보입니다. 기본적으로 켜져 있으며, `config.env`의 `NGINX_STATUS_PAGE_PROXY_CACHE=false`나 Helm 차트의 `nginx.statusPageProxyCache.enabled: false`로 끕니다.
- **페이지 자체 파일.** 게이트웨이는 OneUptime 페이지의 스크립트, 스타일시트, 글꼴 가운데 내용에 따라 이름이 바뀌는 파일도 보관합니다. 앱은 누구나 이 파일을 1년 동안 보관하게 하므로, 몰려든 방문자의 첫 방문은 앱이 다시 시작하는 동안에도 게이트웨이에서 이 파일을 불러옵니다.
- **방문자 주소별 속도 제한.** `config.env`의 `NGINX_EDGE_RATE_LIMIT=true`나 Helm 차트의 `nginx.edgeRateLimit.enabled: true`는 공개 상태 페이지와 대시보드 API에서 방문자 주소마다 초당 60개 요청과 한 번에 120개의 추가 요청까지 허용하고, 그 이상에는 `429`로 응답합니다. `NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND`와 `NGINX_EDGE_RATE_LIMIT_BURST`, 또는 `requestsPerSecond`와 `burst`로 숫자를 바꿉니다. 게이트웨이가 각 방문자의 실제 주소를 보는 곳에서만 켜세요. 주소를 가리는 프록시나 로드 밸런서 뒤에서는 모든 방문자가 제한 하나를 함께 씁니다. [방문자 주소](/docs/installation/docker-compose#방문자-주소)와 Helm 차트의 `nginx.service.externalTrafficPolicy`를 참고하세요.

## 로그인할 수 있는 사람 관리하기

- **싱글 사인온.** 모든 에디션에서 SAML이나 OpenID Connect로 ID 공급자를 통해 사람들을 로그인시키세요. [SSO](/docs/identity/sso)를, 모든 프로젝트에 한 번에 적용하려면 [글로벌 SSO](/docs/identity/global-sso)를 참고하세요. PIV나 CAC 자격 증명을 받는 ID 공급자는 이 방법으로 그 자격 증명을 OneUptime에 가져옵니다.
- **Require it.** **Admin Dashboard > 설정 > 싱글 사인온**에서 서버 전체에 대해 **로그인에 SSO 필수**를 켜세요. 그러면 모든 프로젝트가 마스터 관리자를 뺀 모든 사람에게 SSO를 요구하고, 로그인 페이지는 SSO만 제공합니다.
- **Sign-in links.** The sign-in page offers to email people a link that signs them in without their password; two-factor authentication still applies. Turn off **Let people sign in with an emailed link** in **Admin Dashboard > Settings > Authentication** to take it off the page and stop links already sent. See [Sign in with an emailed link](/docs/introduction/your-account#이메일로-받은-링크로-로그인).
- **2단계 인증.** 비밀번호로 로그인하는 사람은 인증 앱이나 보안 키를 두 번째 단계로 추가할 수 있습니다.
- **계정.** [SCIM](/docs/identity/scim)(Enterprise Edition)으로 ID 공급자에서 계정을 만들고 제거하세요. 그러면 떠난 사람은 계정이 없어질 때 접근 권한도 잃습니다.
- **초대 제안.** 초대할 주소를 입력하는 동안 OneUptime은 프로젝트의 사람들을 제안하고, 서버의 모든 계정은 마스터 관리자에게만 제안합니다. 서버에 둘 이상의 조직이 있다면 **Admin Dashboard > 설정 > 인증**에서 **이 서버의 모든 계정 제안**을 꺼 두세요. 켜면 프로젝트에 사람을 초대할 수 있는 누구에게나 서버에 있는 모든 계정의 이름과 이메일이 보입니다.
- **세션.** [세션 길이](/docs/self-hosted/session-length)(Enterprise Edition)로 로그인이 유지되는 시간과, 사용하지 않은 채로 둘 수 있는 시간을 제한하세요.
- **최소 권한.** 각 사람, 팀, API 키에 필요한 권한만 주고, 각 API 키에는 만료일을 지정하세요. [권한](/docs/permissions/index)을 참고하세요.

## 일어나는 일 기록하기

- 모든 프로젝트에서 [감사 로그](/docs/configuration/audit-logs)(Enterprise Edition)를 켜세요. 각 항목에는 누가 어떤 리소스에 무엇을 했는지와 그 변경 내용이 기록됩니다. 누구도 항목을 편집하거나 삭제할 수 없으며, 항목은 7일에서 180일 동안 보관됩니다.
- 더 오래 보관하려면 항목이 기록되는 대로 SIEM, syslog 수신기 또는 스토리지로 보내세요. [감사 로그 내보내기](/docs/configuration/audit-log-export)를 참고하세요.
- Kubernetes 감사 로그와 로드 밸런서, 노드의 로그는 플랫폼에서 나옵니다.

## 시크릿을 시크릿 저장소에 보관하기

차트에 필요한 비밀번호와 키는 `values.yaml`에 넣지 말고, 직접 만든 Kubernetes Secret으로 차트의 `existingSecret` 값과 `externalSecrets`를 통해 주세요. [시크릿](/docs/self-hosted/secrets)은 각 항목과, 바꾸면 무엇이 깨지는지, 어떻게 교체하는지를 나열합니다. `encryptionSecret`은 그 페이지가 설명하는 교체 Job으로만 교체하세요. 새 값만 넣으면 저장된 모든 자격 증명을 읽을 수 없게 됩니다. `ENCRYPTION_SECRET`의 사본을 백업과 함께 보관하세요. 이 값 없이 복원한 백업은 그 안의 모든 자격 증명을 빈 값으로 읽습니다.

### 파일에서 시크릿 읽기

다음 설정은 각각 파일에서 가져올 수도 있습니다. `NAME_FILE`을 `ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret`처럼 파일 경로로 설정하면, OneUptime은 `NAME`을 그 파일에서 앞뒤의 공백과 줄바꿈을 뺀 채 읽습니다:

- `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD`와 Valkey의 비밀번호: `VALKEY_PASSWORD`, `VALKEY_SENTINEL_PASSWORD`, `VALKEY_QUEUE_PASSWORD`, `VALKEY_QUEUE_SENTINEL_PASSWORD`
- 서버의 이메일 시크릿: `GLOBAL_EMAIL_SMTP_PASSWORD`, `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`, `GLOBAL_EMAIL_SENDGRID_API_KEY`, `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`, `GLOBAL_EMAIL_MAILGUN_API_KEY`, `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN`, `GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`, `VAPID_PRIVATE_KEY`, `LETS_ENCRYPT_ACCOUNT_KEY`
- 이전과 같이 `DATABASE_PASSWORD`

`NAME`과 `NAME_FILE`이 모두 설정되어 있으면 파일이 우선합니다. OneUptime은 시작할 때 파일에서 읽은 각 설정의 이름을 로그에 남기고, `NAME`에 다른 값이 있었으면 그렇다고 알립니다. 파일의 내용은 절대 로그에 남기지 않습니다. 읽을 수 없거나 비어 있는 파일이 있으면 시작을 멈추고, 로그에 그 설정과 파일을 남깁니다.

### Docker Compose

`config.env`에는 Docker Compose 설치의 모든 비밀번호와 키가 들어 있으므로 소유자만 읽을 수 있어야 합니다:

- `npm start`와 설치 프로그램은 소유자만 읽고 쓸 수 있는(모드 `600`) `config.env`를 만듭니다. `config.example.env`에서 직접 복사한 `config.env`가 있으면 `npm start`가 시크릿을 써 넣기 전에 똑같이 합니다.
- `npm start`와 `npm run doctor`는 서버의 다른 사용자가 읽거나 바꿀 수 있는 예전 `config.env`에 대해 경고합니다. `npm run doctor -- --fix`로, 또는 다음 명령으로 비공개로 만드세요:

```bash
chmod 600 config.env
```

- `npm start`, `npm run update`, `npm run doctor`, `npm run backup`은 `config.env`의 소유자나 root로 실행하세요. 다른 사용자는 비공개 `config.env`를 읽을 수 없습니다. 이때 `npm start`와 `npm run doctor`는 멈추고, 파일이 누구 것인지와 무엇을 실행할지 알려 줍니다. 설치를 다른 사용자에게 넘기려면 `sudo chown <user> config.env`로 파일을 넘기세요.
- 어떤 컨테이너도 `config.env`를 읽지 않습니다. `npm start`가 설정을 Docker Compose에 넘깁니다. 비공개 `config.env`는 OneUptime 자체에는 아무것도 바꾸지 않습니다.

시크릿을 `config.env`에서 아예 빼려면 Docker secret으로 앱에 주세요. `ENCRYPTION_SECRET`의 경우:

:::steps
### 키를 파일에 넣기

OneUptime이 실행 중인 키를 앱만 읽을 수 있는 파일에 쓰세요. 앱은 UID 1000으로 실행됩니다. 같은 키를 유지하세요. 새 키로는 OneUptime이 암호화한 것을 읽을 수 없습니다.

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### 파일을 앱에 주기

`docker-compose.yml` 옆에 `docker-compose.override.yml`을 만들거나, 이미 있는 파일에 다음을 추가하세요:

```yaml title="docker-compose.override.yml"
services:
  app:
    secrets:
      - encryption_secret
  ingress:
    secrets:
      - encryption_secret
    environment:
      ENCRYPTION_SECRET_FILE: /run/secrets/encryption_secret
secrets:
  encryption_secret:
    file: /etc/oneuptime/encryption_secret
```

ingress는 앱에 인증서를 물어볼 수 없을 때만 키를 읽습니다.

### OneUptime이 파일을 가리키게 하기

`config.env`에서 `ENCRYPTION_SECRET`을 비우고 파일을 지정하세요:

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### OneUptime 다시 시작

```bash
npm start
```

앱은 키를 어디서 읽었는지 알려 줍니다:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

`ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.`를 출력합니다.
:::

키의 사본을 백업과 함께 보관하세요. `npm run backup`은 데이터베이스를 저장하며, 복원한 데이터베이스에는 같은 `ENCRYPTION_SECRET`이 필요합니다.

`VAPID_PRIVATE_KEY`, `LETS_ENCRYPT_ACCOUNT_KEY`, `GLOBAL_TWILIO_AUTH_TOKEN`, `GLOBAL_EMAIL_` 시크릿도 ingress 없이 같은 방법으로 옮길 수 있습니다. 앱만 이 값들을 읽기 때문입니다. `ONEUPTIME_SECRET`, `REGISTER_PROBE_KEY`, `CLICKHOUSE_PASSWORD`, `VALKEY_PASSWORD`는 `config.env`에 두세요. ingress, 프로브, Docker Compose가 실행하는 ClickHouse와 Valkey도 그곳에서 읽습니다.

### Kubernetes

차트는 각 파드에 Kubernetes Secret의 시크릿을 줍니다. 대신 자체 시크릿 저장소에서 읽으려면 [Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/)와 저장소에 맞는 공급자(HashiCorp Vault, AWS Secrets Manager, Azure Key Vault, Google Secret Manager)로 시크릿을 파일로 마운트하세요. 그런 다음 각 파일을 `NAME_FILE`로 가리키세요.

릴리스의 네임스페이스에 키를 `encryption-secret`이라는 파일에 넣는 `SecretProviderClass`를 `oneuptime-secrets`라는 이름으로 만드세요. 그런 다음 `values.yaml`에 다음을 추가하세요:

```yaml title="values.yaml"
extraVolumes:
  - name: oneuptime-secrets
    csi:
      driver: secrets-store.csi.k8s.io
      readOnly: true
      volumeAttributes:
        secretProviderClass: oneuptime-secrets
extraVolumeMounts:
  - name: oneuptime-secrets
    mountPath: /mnt/secrets
    readOnly: true
extraEnv:
  - name: ENCRYPTION_SECRET_FILE
    value: /mnt/secrets/encryption-secret
```

최상위 `extraVolumes`, `extraVolumeMounts`, `extraEnv`는 이 시크릿을 읽는 모든 서비스에 닿으므로, 각 서비스가 같은 키를 읽습니다. 차트는 여전히 자체 Secret에서 `ENCRYPTION_SECRET`을 설정하지만 파일이 우선하며, 각 파드는 시작할 때 로그에 그 파일을 남깁니다.

설치가 실행 중인 키를 저장소에 넣으세요. 새 키로는 OneUptime이 암호화한 것을 읽을 수 없습니다. 다음 명령은 차트가 만든 키를 출력합니다:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

HashiCorp Vault라면 그 CSI 공급자를 쓰세요. Vault Agent Injector는 각 파드에 어노테이션이 필요한데, 차트는 어노테이션을 추가할 수 없게 되어 있습니다. 차트가 실행하는 데이터베이스의 비밀번호는 차트의 Secret에 그대로 남습니다. 데이터베이스가 그곳에서 읽기 때문입니다.

## 저장된 데이터 보호하기

OneUptime은 구성을 PostgreSQL에, 텔레메트리를 ClickHouse에, 캐시와 큐를 Valkey에 보관합니다. 이들이 쓰는 볼륨을 스토리지 플랫폼으로 암호화하세요. 백업하고, 복원을 시험하세요. Enterprise Edition은 [백업](/docs/installation/backups)에 설명된 대로 PostgreSQL과 ClickHouse를 직접 운영하는 S3 호환 스토리지에 백업합니다.

ClickHouse는 자체 기록도 남깁니다. 실행하는 모든 쿼리를 값이 채워진 채로 `system.query_log`에 쓰며, `debug`와 `trace` 로그 수준에서는 계획한 조건을 서버 로그와 `system.text_log`에 씁니다. 보안 스캔은 찾는 단어를 어떤 로그 수준에서도 이런 기록에 남지 않는 방식으로 보냅니다. 사람의 값을 비교하는 읽기도 같은 방식으로 값을 보내며, 클러스터에서는 각 샤드에 보내지고 기록되는 쿼리에도 남지 않습니다. 누군가 검색하는 주소와 그 주소를 가리는 스크럽 규칙의 토큰, 보안 케이스의 이메일, 주소, URL, 해시, 위협 인텔리전스에서 조회하는 값, 관심 목록의 항목, 네트워크 트래픽을 읽는 주소, 값을 담은 메트릭 이름, 그리고 직접 만든 것을 포함한 데이터 유형의 패턴이 그렇습니다. ClickHouse를 이전 분석기(`enable_analyzer = 0`)로 설정하면, 24.8을 비롯한 일부 버전의 `trace` 줄에는 이런 읽기가 인덱스로 조회하는 값이 여전히 나올 수 있습니다. 로그 검색의 텍스트나 필터에 입력한 주소처럼 다른 읽기는 값을 그대로 보냅니다. OneUptime 자체 ClickHouse는 `warning` 수준으로 로그를 남기고 시스템 로그를 제한된 기간 동안만 보관합니다. 직접 운영하는 ClickHouse라면 똑같이 하세요. [Clickhouse/config.d](https://github.com/OneUptime/oneuptime/tree/main/Clickhouse/config.d)의 파일처럼 `<logger><level>warning</level></logger>`를 설정하고, `system.query_log`와 `system.text_log`에 TTL을 두세요.

## 패치

각 릴리스를 실행하기 전에 [공급망 보안](/docs/self-hosted/supply-chain-security)에 나온 대로 확인하고, [업그레이드](/docs/installation/upgrading)에서 릴리스 노트를 읽으세요. OneUptime은 보안 권고를 GitHub에 게시합니다. 인터넷에 접근할 수 없는 네트워크에서는 [업데이트 확인](/docs/self-hosted/update-checks)이 미러에서 권고를 읽고, 실행 중인 버전에 영향을 주는 권고가 있으면 마스터 관리자에게 알릴 수 있습니다.

인그레스 게이트웨이는 OneUptime이 `nginx` 이미지에 넣어 빌드하는 nginx를 실행하므로, nginx의 보안 수정은 OneUptime 릴리스로 전달됩니다. 게이트웨이가 실행하는 nginx를 확인하려면(Docker Compose에서는 OneUptime을 설치한 폴더에서):

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec ingress nginx -v
```
@tab Kubernetes
```bash
kubectl exec -n <namespace> deploy/<release>-nginx -- nginx -v
```
:::

### Turn HTTP/2 off until you can upgrade

게이트웨이는 설치 자체 주소의 HTTPS 포트에서는 그 주소의 TLS를 직접 종료할 때만 HTTP/2를 사용합니다. 즉 Let's Encrypt 인증서(Docker Compose에서는 `PROVISION_SSL=true`, Kubernetes에서는 `ssl.provision: true`)나 직접 준비한 인증서(`SSL_CERTIFICATE_FILE`, `ssl.certificate.existingSecret`)를 쓸 때입니다. gRPC로 OTLP를 받는 포트인 4317에서는 TLS 없이 HTTP/2를 사용합니다. 직접 운영하는 로드 밸런서나 ingress가 그 앞에서 TLS를 종료하면, 게이트웨이는 HTTPS 포트에서 HTTP/1.1만 사용합니다.

따라서 nginx가 HTTP/2의 취약점을 수정했는데 아직 OneUptime을 업그레이드할 수 없다면, TLS를 종료하는 게이트웨이에서 HTTP/2를 끄세요. 해결책은 업그레이드이며, 이 설정은 업그레이드할 수 있을 때까지 HTTP/2를 닫아 둡니다. 예를 들어 nginx 1.30.7은 게이트웨이에 닿을 수 있는 누구나 워커 프로세스를 중단시키고, 경우에 따라 그 안에서 코드를 실행할 수 있게 하던 CVE-2026-123007과 CVE-2026-123633을 수정했습니다. 이전 nginx를 쓰는 게이트웨이에는 두 취약점이 모두 있으며, 이 설정이 아직 없는 릴리스에서 온 것이므로 업그레이드하세요.

:::tabs
@tab Docker Compose
```bash title="config.env"
NGINX_HTTP2=off
```

그런 다음 새 `config.env`로 컨테이너를 다시 만드세요:

```bash
npm run start
```
@tab Kubernetes
```yaml title="values.yaml"
nginx:
  http2: false
```

그런 다음 적용하세요:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

그러면 게이트웨이의 로그에 `HTTP/2 is off`가 나옵니다. HTTP/2를 요청해도 HTTP/1.1을 받습니다. 다음 명령은 HTTP/2가 꺼져 있는 동안 `1.1`을, 켜져 있는 동안 `2`를 출력합니다.

```bash
curl -s -o /dev/null -w '%{http_version}\n' --http2 https://oneuptime.example.com
```

- **작동하지 않게 되는 것.** 설치 주소로 보내는 gRPC 기반 OTLP입니다. gRPC에는 HTTP/2가 필요하므로 게이트웨이는 익스포터의 연결을 거부하고, 익스포터는 애플리케이션 프로토콜에 관한 TLS 오류를 보고합니다. HTTP 기반 OTLP는 계속 작동하며, 브라우저는 HTTP/1.1로 전환합니다.
- **유지되는 기간.** 다시 설정할 때까지입니다: `NGINX_HTTP2=on`, Kubernetes에서는 `nginx.http2: true`. 다시 시작하거나 업그레이드해도 유지되므로, 게이트웨이가 수정된 nginx를 실행하게 되면 다시 설정하세요. 그때까지 Docker Compose에서는 `npm start`와 `npm run doctor`가, Kubernetes에서는 `helm install`과 `helm upgrade`가 HTTP/2가 꺼져 있다고 알려 줍니다.
- **해결하지 못하는 것.** HTTP/2 밖의 모든 것입니다. nginx 1.30.7은 CVE-2026-118899도 수정했는데, 이는 자체 도메인에 있는 상태 페이지의 리스너를 포함해 인증서가 있는 모든 HTTPS 리스너에 닿는 TLS 1.3 기반 서비스 거부 취약점입니다. 이것은 업그레이드로만 해결됩니다.

## 암호화와 FIPS 140

OneUptime의 이미지는 FIPS 140 검증 빌드가 아닙니다. 서비스는 Node.js에서 실행되며, Node.js의 암호화는 함께 빌드된 OpenSSL에서 옵니다. Node.js는 FIPS 140 검증 모듈에 맞춰 빌드되고 FIPS 모드로 시작될 때만 그 모듈을 사용하는데, OneUptime의 이미지는 그렇게 빌드되지 않습니다. PostgreSQL, ClickHouse, Valkey는 각자의 암호화 라이브러리를 사용합니다. 노드를 FIPS 모드로 실행해도 컨테이너 안에서 실행되는 것은 바뀌지 않습니다.

FIPS 140 검증 암호화가 필요한 곳에서는:

- 클러스터 밖에서 오는 TLS는 검증된 모듈을 쓰는 로드 밸런서나 인그레스 컨트롤러에서 종료하고, 클러스터의 내부 네트워크는 경계 안에 두세요.
- 데이터베이스의 볼륨은 스토리지 플랫폼의 검증된 모듈로 암호화하세요.
- 요구 사항은 [OneUptime](mailto:sales@oneuptime.com)에 문의하세요.

## 체크리스트

| 요구 사항 | 충족하는 곳 |
| --- | --- |
| root 없이, 권한 상승 없이, capability를 제거한 채로 실행되는 컨테이너 | 위와 같은 `app`, `worker`, `telemetryWriter` 보안 컨텍스트, 프로브의 기본값 |
| 필요하지 않은 아웃바운드 연결 없음 | 에어갭 값, 그리고 네트워크 정책 |
| 암호화된 전송 | 로드 밸런서나 인그레스의 TLS |
| 중앙 로그인, 다중 인증 | **로그인에 SSO 필수**를 켠 SSO, ID 공급자의 인증 요소 |
| 계정 수명 주기 | ID 공급자의 SCIM |
| 세션 제한 | 세션 길이 |
| 중앙에 보관되는 변조 방지 감사 기록 | 감사 로그와 감사 로그 내보내기 |
| 알려진 출처의 소프트웨어 | 이미지와 차트 서명, SBOM, 취약점 보고서 |
| 읽을 수 있는 파일에 두지 않는 시크릿 | 소유자만 읽을 수 있는 `config.env`, Docker secret이나 CSI 시크릿 볼륨을 쓰는 `NAME_FILE` 설정 |
| FIPS 140 검증 암호화 | 위와 같이 로드 밸런서, 인그레스, 스토리지 |

## 다음 단계

:::cards
- [NIST SP 800-53 통제 매핑](/docs/self-hosted/nist-800-53): 각 통제 계열, OneUptime이 다루는 것, 직접 맡아야 하는 것.
- [공급망 보안](/docs/self-hosted/supply-chain-security): 실행하기 전에 모든 이미지와 차트를 확인합니다.
- [에어갭 설치](/docs/installation/air-gapped): 인터넷이 없는 네트워크에 릴리스를 반입합니다.
:::
