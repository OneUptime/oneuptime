# 보안 강화 가이드

규제 대상 네트워크나 에어갭 네트워크에 맞게 자체 호스팅 OneUptime의 보안을 강화하세요. 컨테이너는 필요한 최소 권한으로 실행하고, 트래픽은 경계 안에 유지하며, 보안 검토에서 요구하는 통제를 켜세요. 각 섹션에서 이를 처리하는 설정을 알려 줍니다.

OneUptime용 DISA STIG는 없습니다. 이 가이드는 STIG와 SRG 검토가 Kubernetes 위의 애플리케이션에 흔히 요구하는 것을 따르며, 요구 사항을 OneUptime이 아니라 플랫폼이 충족하는 경우에는 그렇다고 밝힙니다. 인가에 무엇이 필요한지는 평가자가 결정합니다.

:::cards
- [최소 권한](#최소-권한으로-컨테이너-실행하기): 각 컨테이너가 할 수 있는 일, 그리고 더 많은 일을 할 수 있는 컨테이너와 그 이유.
- [네트워크](#트래픽을-경계-안에-유지하기): 스스로 외부로 연결하지 않는 설치와 네트워크 정책.
- [ID 관리](#로그인할-수-있는-사람-제어하기): 모든 사람을 위한 싱글 사인온, 2단계 인증, 세션 제한.
- [FIPS 140](#암호화와-fips-140): OneUptime의 이미지가 사용하는 것과 검증된 모듈이 들어갈 자리.
:::

## 최소 권한으로 컨테이너 실행하기

Helm 차트는 아무것도 설정하지 않아도 각 컨테이너에 필요한 것만 줍니다. OneUptime의 서비스는 UID 1000으로, 인그레스 게이트웨이는 nginx 자체 사용자로, 프로브는 UID 65532로 실행됩니다. 어느 것도 root로 실행되지 않고, 실행 중에 권한을 더 얻지 않으며, Kubernetes API 토큰을 갖지 않습니다. 모두 `RuntimeDefault` seccomp 프로필 아래에서, 쓸 수 없는 루트 파일 시스템 위에서 실행됩니다.

일부 컨테이너는 의도적으로 더 많은 것을 유지합니다:

| 컨테이너 | 유지하는 것 | 이유 |
| --- | --- | --- |
| PostgreSQL과 ClickHouse | root로 시작한 다음 자체 사용자로 바뀝니다. | 설치에 이미 있는 데이터를 그 사용자에게 넘기기 위해서입니다. |
| 프로브 | `NET_RAW`와 `NET_BIND_SERVICE` capability | 핑을 보내고 1024 미만의 포트에서 수신하기 위해서입니다. |
| 글로벌 Runner | 사용자를 바꿀 권한 | 각 단계를 별도의 사용자로 실행하기 위해서입니다. |

Pod Security `restricted`를 강제하는 네임스페이스가 요구하는 것처럼 이것까지 빼려면 값 하나를 설정하세요. 그러면 각 단계는 Runner 자체 사용자로 실행됩니다:

```yaml title="values.yaml"
platform:
  preset: restricted
```

OpenShift에서는 `openshift`를, GKE Autopilot에서는 `gke-autopilot`을 설정하세요. [각 컨테이너가 할 수 있는 일](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do)에 모든 컨테이너와 그 사용자가 나와 있습니다. 서비스 자체의 `podSecurityContext`나 `containerSecurityContext`에 설정한 값은 차트의 값보다 우선합니다.

차트는 의도적으로 CPU 제한을 설정하지 않습니다. 제한에 도달한 컨테이너는 노드가 한가해도 0.1초마다 남은 시간 동안 멈추고, 응답 중이던 모든 요청이 기다립니다. 정책에서 CPU 제한을 요구한다면 `<service>.resources.limits.cpu`를 설정하세요.

## 트래픽을 경계 안에 유지하기

- **스스로 외부로 연결하지 않음.** [에어갭 설치](/docs/installation/air-gapped#자체-레지스트리에서-설치하기)의 값을 사용하면, 누군가 연동을 설정하기 전까지 OneUptime은 네트워크 밖으로 연결하지 않습니다. [네트워크 밖으로 나가는 연결](/docs/self-hosted/architecture#네트워크-밖으로-나가는-연결)에 각 연결이 나와 있습니다.
- **네트워크 정책.** 차트는 `NetworkPolicy`를 만들지 않습니다. 직접 작성하세요. 인그레스 게이트웨이로 들어오는 트래픽만 허용하고, 서비스끼리, 그리고 데이터베이스와 DNS로 연결하는 것을 허용하고, 그 밖의 모든 이그레스는 거부하세요. 그런 다음 메일 서버처럼 설정하는 각 연동의 이그레스를 허용하세요.
- **사설 주소.** 모니터, 웹훅, 워크플로가 네트워크 안에서 접근할 수 있는 대상을 정하세요. [프라이빗 네트워크 접근](/docs/self-hosted/private-network-access)을 참조하세요.
- Air-gapped malware scanning: when using bundled ClamAV (`clamav.enabled: true` or `COMPOSE_PROFILES=clamav`), set `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR`) to an internal CVD signature mirror (with `ssl.trustedCaBundle` or `TRUSTED_CA_CERTIFICATES_FILE` for internal-CA HTTPS mirrors), or set `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) with preloaded signatures in `clamav.existingSignaturesPvc` so ClamAV never connects to `database.clamav.net`.

## 전송 중인 트래픽 암호화하기

- 설치 주소의 TLS는 로드 밸런서나 인그레스에서 자체 인증 기관의 인증서로 종료하세요. 설치는 `ssl.provision`을 켰을 때만 Let's Encrypt에 인증서를 주문합니다.
- `ssl.skipVerification`은 꺼 두세요. 이 설정은 설치가 하는 모든 호출에서 인증서 확인을 끕니다. 대신 `ssl.trustedCaBundle`로 내부 인증 기관을 신뢰하세요. [자체 인증 기관 신뢰하기](/docs/self-hosted/private-network-access#자체-인증-기관-신뢰하기)를 참조하세요.
- 자체 도메인을 쓰는 각 상태 페이지에 인증서를 업로드하세요. 인증서가 없으면 설치가 Let's Encrypt에 주문합니다. [상태 페이지 인증서](/docs/status-pages/branding-and-domains#ssl-인증서)를 참조하세요.

## 방문자가 몰릴 때 버티기

상태 페이지는 무언가가 다운되어 앱이 가장 바쁠 때 가장 많은 방문자를 모읍니다. 인그레스 게이트웨이가 그 부하를 앱에서 덜어 줍니다:

- **상태 페이지 마이크로 캐시.** 게이트웨이는 모두에게 공개된 상태 페이지에 대해 앱이 응답한 내용을 앱이 허용하는 시간(초) 동안 보관하고, 다음 방문자에게는 직접 응답하며, 앱이 다시 시작되거나 실패하는 동안에도 계속 제공합니다. 비공개 페이지, 비밀번호나 싱글 사인온 뒤에 있는 페이지, IP 허용 목록이 있는 페이지의 응답과 `Authorization` 헤더를 붙인 요청의 응답은 보관하지 않습니다. 유일한 예외는 링크가 있으면 누구나 볼 수 있는 페이지의 임베드 상태 배지입니다. 끄거나 토큰을 다시 생성한 배지도 최대 3분 동안 이전 링크에서 계속 보입니다. 기본적으로 켜져 있으며, `config.env`의 `NGINX_STATUS_PAGE_PROXY_CACHE=false` 또는 Helm 차트의 `nginx.statusPageProxyCache.enabled: false`로 끕니다.
- **페이지 자체 파일.** 게이트웨이는 내용에 따라 이름이 바뀌는 OneUptime 페이지의 스크립트, 스타일시트, 글꼴도 보관합니다. 앱이 누구에게나 1년 동안 보관하도록 허용하는 파일이므로, 몰려든 방문자의 첫 방문도, 앱이 다시 시작되는 동안에도 게이트웨이에서 이 파일을 불러옵니다.
- **방문자 주소별 속도 제한.** `config.env`의 `NGINX_EDGE_RATE_LIMIT=true` 또는 Helm 차트의 `nginx.edgeRateLimit.enabled: true`는 공개 상태 페이지와 대시보드 API에서 각 방문자 주소를 초당 60개 요청과 한 번에 몰리는 120개의 추가 요청으로 제한하고, 이를 넘으면 `429`로 응답합니다. `NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND`와 `NGINX_EDGE_RATE_LIMIT_BURST`, 또는 `requestsPerSecond`와 `burst`로 숫자를 바꿉니다. 게이트웨이가 각 방문자의 실제 주소를 볼 수 있는 곳에서만 켜세요. 주소를 가리는 프록시나 로드 밸런서 뒤에서는 모든 방문자가 하나의 제한을 함께 씁니다. [방문자 주소](/docs/installation/docker-compose#방문자-주소)와 Helm 차트의 `nginx.service.externalTrafficPolicy`를 참조하세요.

## 로그인할 수 있는 사람 제어하기

- **싱글 사인온.** 모든 에디션에서 SAML 또는 OpenID Connect로 ID 공급자를 통해 로그인하게 하세요. [SSO](/docs/identity/sso)를 참조하고, 모든 프로젝트에 한 번에 적용하려면 [글로벌 SSO](/docs/identity/global-sso)를 참조하세요. PIV 또는 CAC 자격 증명을 받는 ID 공급자라면 이 방식으로 OneUptime에서도 그 자격 증명을 쓸 수 있습니다.
- **필수로 설정.** **Admin Dashboard > 설정 > SSO**에서 서버 전체에 **로그인에 SSO 필수**를 켜세요. 그러면 모든 프로젝트가 마스터 관리자를 제외한 모든 사람에게 SSO를 요구하고, 로그인 페이지에는 SSO만 표시됩니다.
- **로그인 링크.** 로그인 페이지는 비밀번호 없이 로그인하게 해 주는 링크를 이메일로 보내 줍니다. 2단계 인증은 그대로 적용됩니다. 이 옵션을 페이지에서 없애고 이미 보낸 링크를 막으려면 **Admin Dashboard > 설정 > 인증**에서 **이메일로 보낸 링크로 로그인 허용**을 끄세요. [이메일로 받은 링크로 로그인](/docs/introduction/your-account#이메일로-받은-링크로-로그인)을 참고하세요.
- **2단계 인증.** 비밀번호로 로그인하는 사람은 두 번째 단계로 인증 앱이나 보안 키를 추가할 수 있습니다.
- **마스터 관리자의 2단계 인증.** **Admin Dashboard > 설정 > 인증**에서 **모든 마스터 관리자에게 2단계 인증 필수**를 켜면, 비밀번호나 이메일로 받은 링크로 로그인하는 모든 마스터 관리자가 두 번째 단계도 거칩니다. 나중에 마스터 관리자가 된 사람도 마찬가지입니다. 켜면 두 번째 인증 요소가 없는 마스터 관리자는 로그아웃되고(켠 세션은 제외), 각자 다음 로그인 때 인증 앱이나 보안 키를 설정합니다. 켜져 있는 동안에는 어떤 마스터 관리자도 자기 2단계 인증을 끌 수 없습니다. SSO로 계정이 만들어진 마스터 관리자는 제외됩니다. 그들의 ID 공급자가 두 번째 인증 요소를 요구하기 때문입니다. 이메일로 받은 링크로 로그인할 때만 두 번째 단계도 거칩니다.
- **계정.** [SCIM](/docs/identity/scim)(Enterprise Edition)으로 ID 공급자에서 계정을 만들고 제거하세요. 그러면 퇴사한 사람은 계정이 사라질 때 접근 권한도 잃습니다.
- **초대 제안.** 초대할 주소를 입력하면 OneUptime은 해당 프로젝트의 구성원을 제안하고, 서버의 모든 계정은 마스터 관리자에게만 제안합니다. 서버가 둘 이상의 조직을 호스팅한다면 **Admin Dashboard > 설정 > 인증**에서 **이 서버의 모든 계정 제안**을 꺼 두세요. 켜면 프로젝트에 사람을 초대할 수 있는 누구에게나 서버에 있는 모든 계정의 이름과 이메일이 표시됩니다.
- **초대 없이 참여.** 팀에 추가된 사람은 먼저 초대를 수락합니다. 서버가 둘 이상의 조직을 호스팅한다면 **Admin Dashboard > 설정 > 인증**에서 **초대 없이 팀에 사람 추가**를 꺼 두세요. 켜면 팀에 사람을 추가할 수 있는 누구나 서버의 어떤 계정이든 그 주인에게 묻지 않고 자기 프로젝트로 데려올 수 있습니다. [초대 없이 사람 추가하기](/docs/permissions/inviting-people#초대-없이-사람-추가하기)를 참고하세요.
- **세션.** [세션 길이](/docs/self-hosted/session-length)(Enterprise Edition)로 로그인이 지속되는 시간과 사용하지 않은 채 유지될 수 있는 시간을 제한하세요.
- **최소 권한.** 각 사람, 팀, API 키에 필요한 권한만 부여하고, 각 API 키에는 만료일을 지정하세요. [권한](/docs/permissions/index)을 참조하세요.

### 마스터 관리자가 다시 들어오게 하기

두 번째 단계나 비밀번호를 잃은 마스터 관리자는 다른 마스터 관리자에게 재설정을 요청합니다. 마스터 관리자가 한 명뿐이라면, OneUptime이 실행되는 곳에서 명령 하나로 다시 들어올 수 있습니다:

:::tabs
@tab Docker Compose
OneUptime을 설치한 폴더에서:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime recover-admin you@example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime recover-admin you@example.com
```
:::

이 명령은 계정의 인증 앱, 패스키, 보안 키, 백업 코드를 제거하고, 세션을 끝내고, 새 비밀번호를 정할 링크를 출력합니다. 링크는 하루 안에 한 번, 링크를 가진 사람 누구에게나 작동합니다. 전에 두 번째 단계를 요구했다면 계속 요구합니다. 계정은 다음 로그인 때 새로 설정합니다. 이 명령은 마스터 관리자에게만 작동하며, 해당 프로젝트의 [감사 로그](/docs/configuration/audit-logs)(Enterprise Edition)에 기록됩니다.

독립 실행 빠른 시작에서는 `docker compose -f compose.quickstart.yml exec -T app oneuptime recover-admin you@example.com` 명령을 실행하세요.

## 일어난 일 기록하기

- 모든 프로젝트에서 [감사 로그](/docs/configuration/audit-logs)(Enterprise Edition)를 켜세요. 각 항목은 누가 작업했는지, 어떤 리소스에 무엇을 했는지, 그리고 변경 내용을 기록합니다. 누구도 항목을 편집하거나 삭제할 수 없으며, 항목은 7일에서 180일까지 보관됩니다.
- 더 오래 보관하려면 항목을 기록되는 대로 SIEM, syslog 수신기 또는 스토리지로 보내세요. [감사 로그 내보내기](/docs/configuration/audit-log-export)를 참조하세요.
- Kubernetes 감사 로그와 로드 밸런서 및 노드의 로그는 플랫폼에서 나옵니다.

## 시크릿 저장소에 비밀 값 보관하기

차트에 필요한 비밀번호와 키는 `values.yaml`에 넣지 말고, 차트의 `existingSecret` 값과 `externalSecrets`를 통해 직접 만든 Kubernetes 시크릿으로 전달하세요. [시크릿](/docs/self-hosted/secrets)에는 각 시크릿과, 바꾸면 무엇이 깨지는지, 어떻게 로테이션하는지가 나와 있습니다. `encryptionSecret`은 그 페이지에서 설명하는 로테이션 Job으로만 로테이션하세요. 새 값만 넣으면 저장된 모든 자격 증명을 읽을 수 없게 됩니다. `ENCRYPTION_SECRET`의 사본을 백업과 함께 보관하세요. 이 값 없이 복원한 백업은 보관된 모든 자격 증명을 빈 값으로 읽습니다.

### 파일에서 시크릿 읽기

이 설정들은 각각 파일에서 가져올 수도 있습니다. `NAME_FILE`을 `ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret`처럼 파일 경로로 설정하면, OneUptime은 앞뒤의 공백과 줄바꿈을 뺀 파일 내용으로 `NAME`을 읽습니다:

- `ENCRYPTION_SECRET`, `ENCRYPTION_SECRET_PREVIOUS`, `ONEUPTIME_SECRET` 및 `REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD`와 Valkey의 비밀번호: `VALKEY_PASSWORD`, `VALKEY_SENTINEL_PASSWORD`
- 서버의 이메일 시크릿: `GLOBAL_EMAIL_SMTP_PASSWORD`, `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`, `GLOBAL_EMAIL_SENDGRID_API_KEY`, `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`, `GLOBAL_EMAIL_MAILGUN_API_KEY`, `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN`, `GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`, `VAPID_PRIVATE_KEY` 및 `LETS_ENCRYPT_ACCOUNT_KEY`
- 이전과 같이 `DATABASE_PASSWORD`

`NAME`과 `NAME_FILE`이 모두 설정되어 있으면 파일이 우선합니다. OneUptime은 시작할 때 파일에서 읽은 각 설정의 이름을 로그에 남기고, `NAME`에 다른 값이 들어 있었으면 그렇다고 알립니다. 파일의 내용은 절대 로그에 남기지 않습니다. 읽을 수 없는 파일이나 빈 파일이 있으면 시작을 멈추고, 로그에 해당 설정과 파일의 이름을 남깁니다.

### Docker Compose

`config.env`에는 Docker Compose 설치의 모든 비밀번호와 키가 담기므로, 소유자만 읽을 수 있어야 합니다:

- `npm start`와 설치 프로그램은 `config.env`를 소유자만 읽고 쓸 수 있게(모드 `600`) 만듭니다. `config.example.env`에서 직접 복사한 `config.env`로 `npm start`를 실행해도, 시크릿을 쓰기 전에 똑같이 합니다.
- `npm start`와 `npm run doctor`는 서버의 다른 사용자가 읽거나 바꿀 수 있는 이전 `config.env`에 대해 경고합니다. `npm run doctor -- --fix`로, 또는 다음 명령으로 비공개로 만드세요:

```bash
chmod 600 config.env
```

- `npm start`, `npm run update`, `npm run doctor`, `npm run backup`은 `config.env`를 소유한 사용자나 root로 실행하세요. 다른 사용자는 비공개 `config.env`를 읽을 수 없습니다. `npm start`, `npm run update`, `npm run doctor`는 멈추고, 누구의 파일인지와 무엇을 실행해야 하는지 알려 줍니다. 설치를 다른 사용자에게 넘기려면 `sudo chown <user> config.env`로 파일을 넘기세요.
- `config.env`를 읽는 컨테이너는 없습니다. `npm start`가 그 설정을 Docker Compose에 넘깁니다. `config.env`를 비공개로 만들어도 OneUptime 자체에는 아무것도 바뀌지 않습니다.

시크릿을 `config.env`에서 아예 빼려면 Docker 시크릿으로 앱에 전달하세요. `ENCRYPTION_SECRET`의 경우:

:::steps
### 키를 파일에 넣기

OneUptime이 사용 중인 키를 앱만 읽을 수 있는 파일에 쓰세요. 앱은 UID 1000으로 실행됩니다. 같은 키를 유지하세요. 새 키로는 OneUptime이 암호화한 것을 읽을 수 없습니다.

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### 앱에 파일 전달하기

`docker-compose.yml` 옆에 `docker-compose.override.yml`을 만들거나, 기존 파일에 다음을 추가하세요:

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

인그레스는 앱에 인증서를 요청할 수 없을 때만 키를 읽습니다.

### OneUptime이 파일을 가리키게 하기

`config.env`에서 `ENCRYPTION_SECRET`을 비우고 파일을 지정하세요:

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### OneUptime 다시 시작하기

```bash
npm start
```

앱은 키를 어디에서 읽었는지 알려 줍니다:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

`ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.`라고 출력됩니다.
:::

키의 사본을 백업과 함께 보관하세요. `npm run backup`은 데이터베이스를 저장하며, 복원한 데이터베이스에는 같은 `ENCRYPTION_SECRET`이 필요합니다.

To rotate a key kept in a file without putting the old key back in `config.env`, copy the old key into a second secret file, mount it for the app, and set `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` to its path while the rotation runs.

`VAPID_PRIVATE_KEY`, `LETS_ENCRYPT_ACCOUNT_KEY`, `GLOBAL_TWILIO_AUTH_TOKEN`, `GLOBAL_EMAIL_` 시크릿도 인그레스 없이 같은 방식으로 옮깁니다. 앱만 이 값을 읽기 때문입니다. `ONEUPTIME_SECRET`, `REGISTER_PROBE_KEY`, `CLICKHOUSE_PASSWORD`, `VALKEY_PASSWORD`는 `config.env`에 두세요. 인그레스, 프로브, 그리고 Docker Compose가 실행하는 ClickHouse와 Valkey도 그곳에서 이 값을 읽습니다.

### Kubernetes

차트는 각 파드에 Kubernetes Secret에서 시크릿을 전달합니다. 대신 시크릿 저장소에서 읽으려면 [Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/)와 저장소에 맞는 공급자(HashiCorp Vault, AWS Secrets Manager, Azure Key Vault 또는 Google Secret Manager)로 시크릿을 파일로 마운트하세요. 그런 다음 `NAME_FILE`이 각 파일을 가리키게 하세요.

릴리스의 네임스페이스에, 키를 `encryption-secret`이라는 파일에 넣는 `SecretProviderClass`를 `oneuptime-secrets`라는 이름으로 만드세요. 그런 다음 `values.yaml`에 다음을 추가하세요:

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

최상위 `extraVolumes`, `extraVolumeMounts`, `extraEnv`는 이 시크릿을 읽는 모든 서비스에 적용되므로, 모든 서비스가 같은 키를 읽습니다. 차트는 여전히 Secret에서 `ENCRYPTION_SECRET`을 설정하지만 파일이 우선하며, 각 파드는 시작할 때 로그에 그 파일을 기록합니다.

To rotate a key mounted from your secret store without copying the old key into a Kubernetes Secret, mount the old key as a second file (such as `/mnt/secrets/encryption-secret-previous`) and set `encryptionSecretRotation.previousSecret.file` to its path. The chart sets `ENCRYPTION_SECRET_PREVIOUS_FILE` on every pod and on the rotation Job.

`ONEUPTIME_SECRET_FILE`을 쓰면 `helm test`, doctor CronJob, CloudNativePG 백업 보고서도 같은 파일에서 클러스터 키를 읽으므로, 차트는 그 파일이 든 볼륨을 이들의 파드에도 마운트합니다. 두 CronJob은 각자의 서비스 계정 `<release>-doctor`와 `<release>-postgresql-cnpg-backup-report`로 실행됩니다. 서비스 계정을 이름으로 허용하는 저장소라면 이들도 허용해야 합니다.

설치가 사용 중인 키를 저장소에 넣으세요. 새 키로는 OneUptime이 암호화한 것을 읽을 수 없습니다. 다음 명령은 차트가 만든 키를 출력합니다:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

HashiCorp Vault에서는 해당 CSI 공급자를 사용하세요. Vault Agent Injector는 각 파드에 어노테이션이 필요한데, 차트에서는 이를 추가할 수 없습니다. 차트가 실행하는 데이터베이스의 비밀번호는 차트의 Secret에 남습니다. 데이터베이스가 그곳에서 비밀번호를 읽기 때문입니다.

## 저장 데이터 보호하기

OneUptime은 구성과 작업 큐를 PostgreSQL에, 텔레메트리를 ClickHouse에, 캐시를 Valkey에 보관합니다. 이들이 사용하는 볼륨은 스토리지 플랫폼으로 암호화하세요. 백업하고 복원을 테스트하세요. Enterprise Edition은 [백업](/docs/installation/backups)에서 설명하는 대로 PostgreSQL과 ClickHouse를 직접 운영하는 S3 호환 스토리지에 백업합니다.

ClickHouse는 자체 기록도 남깁니다. 실행하는 모든 쿼리를 값이 채워진 채로 `system.query_log`에 기록하고, `debug`와 `trace` 로그 수준에서는 계획한 조건을 서버 로그와 `system.text_log`에 기록합니다. 보안 스캔은 찾는 단어를 어떤 로그 수준에서도 이 기록들에 남지 않는 방식으로 보냅니다. 사람의 값을 비교하는 읽기도 같은 방식으로 값을 보내며, 클러스터에서는 각 샤드가 받아서 기록하는 쿼리에도 값이 들어가지 않습니다. 누군가 검색하는 주소와 스크럽 규칙이 그 주소를 가리는 토큰, 보안 케이스의 이메일, 주소, URL, 해시, 위협 인텔리전스에서 조회하는 값, 관심 목록의 항목, 네트워크 트래픽을 읽는 주소, 값을 담은 메트릭 이름, 그리고 직접 만든 것을 포함한 데이터 유형의 패턴이 그렇습니다. ClickHouse를 이전 분석기(`enable_analyzer = 0`)로 설정하면, 24.8을 비롯한 일부 버전의 `trace` 줄에는 이 읽기 중 하나가 인덱스로 조회하는 값이 여전히 보일 수 있습니다. 로그 검색의 텍스트나 필터에 입력한 주소처럼, 다른 읽기는 값을 그대로 보냅니다. OneUptime 자체의 ClickHouse는 `warning` 수준으로 로그를 남기고 시스템 로그를 제한된 기간 동안만 보관합니다. 자체 ClickHouse를 운영한다면 [Clickhouse/config.d](https://github.com/OneUptime/oneuptime/tree/main/Clickhouse/config.d)의 파일처럼 똑같이 하세요. `<logger><level>warning</level></logger>`를 설정하고, `system.query_log`와 `system.text_log`에 TTL을 설정하세요.

## 패치하기

[공급망 보안](/docs/self-hosted/supply-chain-security)에서 보여 주는 대로 각 릴리스를 실행하기 전에 확인하고, [업그레이드](/docs/installation/upgrading)에서 릴리스 노트를 읽으세요. OneUptime은 보안 권고를 GitHub에 게시합니다. 인터넷에 접근할 수 없는 네트워크에서는 [업데이트 확인](/docs/self-hosted/update-checks)이 미러에서 보안 권고를 읽고, 실행 중인 버전에 영향을 주는 권고가 있으면 마스터 관리자에게 알릴 수 있습니다.

인그레스 게이트웨이는 nginx를 실행하며, OneUptime이 이를 자체 `nginx` 이미지에 넣어 빌드하므로 nginx의 보안 수정 사항은 OneUptime 릴리스로 제공됩니다. 게이트웨이가 실행하는 nginx를 확인하려면(Docker Compose에서는 OneUptime을 설치한 폴더에서):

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

### 업그레이드할 수 있을 때까지 HTTP/2 끄기

게이트웨이가 설치 자체 주소의 HTTPS 포트에서 HTTP/2로 통신하는 것은 그 주소의 TLS를 직접 종료할 때뿐입니다. 인증서는 Let's Encrypt 인증서(Docker Compose에서는 `PROVISION_SSL=true`, Kubernetes에서는 `ssl.provision: true`)든 자체 인증서(`SSL_CERTIFICATE_FILE`, `ssl.certificate.existingSecret`)든 상관없습니다. gRPC를 통한 OTLP 포트 4317에서는 TLS 없이 HTTP/2로 통신합니다. 자체 로드 밸런서나 인그레스가 앞에서 TLS를 종료하면, 게이트웨이는 HTTPS 포트에서 HTTP/1.1로만 통신합니다.

따라서 nginx가 HTTP/2의 취약점을 수정했는데 아직 OneUptime을 업그레이드할 수 없다면, TLS를 종료하는 게이트웨이에서 HTTP/2를 끄세요. 해결책은 업그레이드이며, 이 설정은 업그레이드할 수 있을 때까지 HTTP/2를 닫아 둡니다. 예를 들어 nginx 1.30.7은 CVE-2026-123007과 CVE-2026-123633을 수정했는데, 이 취약점들은 게이트웨이에 접근할 수 있는 누구나 워커 프로세스를 중단시키고 그 안에서 코드를 실행할 수도 있게 했습니다. 이전 nginx를 실행하는 게이트웨이에는 두 취약점이 모두 있고, 이 설정이 아직 없는 릴리스에서 온 것이므로 업그레이드하세요.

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

그러면 게이트웨이의 로그에 `HTTP/2 is off`가 표시됩니다. HTTP/2를 요청해도 HTTP/1.1로 응답합니다. 다음 명령은 HTTP/2가 꺼져 있으면 `1.1`을, 켜져 있으면 `2`를 출력합니다.

```bash
curl -s -o /dev/null -w '%{http_version}\n' --http2 https://oneuptime.example.com
```

- **작동하지 않게 되는 것.** 설치 주소로 보내는 gRPC를 통한 OTLP입니다. gRPC에는 HTTP/2가 필요하므로 게이트웨이가 익스포터의 연결을 거부하고, 익스포터는 애플리케이션 프로토콜에 관한 TLS 오류를 보고합니다. HTTP를 통한 OTLP는 계속 작동하며, 브라우저는 HTTP/1.1로 전환합니다.
- **지속 기간.** 되돌릴 때까지입니다. `NGINX_HTTP2=on`, 또는 Kubernetes에서는 `nginx.http2: true`로 되돌리세요. 다시 시작하거나 업그레이드해도 유지되므로, 게이트웨이가 수정된 nginx를 실행하면 되돌리세요. 그때까지는 Docker Compose의 `npm start`와 `npm run doctor`, Kubernetes의 `helm install`과 `helm upgrade`가 HTTP/2가 꺼져 있다고 알려 줍니다.
- **해결하지 못하는 것.** HTTP/2 밖의 모든 것입니다. nginx 1.30.7은 CVE-2026-118899도 수정했는데, 이는 자체 도메인을 쓰는 상태 페이지의 리스너를 포함해 인증서가 있는 모든 HTTPS 리스너에 영향을 주는 TLS 1.3 서비스 거부 취약점입니다. 이것은 업그레이드로만 해결됩니다.

## 암호화와 FIPS 140

OneUptime의 이미지는 FIPS 140 검증 빌드가 아닙니다. 서비스는 OpenSSL, AWS-LC 등 사용하는 암호화 라이브러리와 함께 빌드되며, 그중 어느 것도 FIPS 140 검증 모듈이 아닙니다. PostgreSQL, ClickHouse, Valkey는 자체 암호화 라이브러리를 사용합니다. 노드를 FIPS 모드로 실행해도 컨테이너 안에서 실행되는 것은 바뀌지 않습니다.

FIPS 140 검증 암호화가 필요한 경우:

- 클러스터 외부에서 오는 TLS는 검증된 모듈을 사용하는 로드 밸런서나 인그레스 컨트롤러에서 종료하고, 클러스터 내부 네트워크는 경계 안에 두세요.
- 데이터베이스 볼륨은 스토리지 플랫폼의 검증된 모듈로 암호화하세요.
- 요구 사항은 [OneUptime](mailto:sales@oneuptime.com)에 문의하세요.

### 양자 내성 암호(TLS 1.3 하이브리드 키 교환)

OneUptime의 nginx 인그레스가 TLS를 종단할 때(사용자 지정 도메인 상태 페이지 또는 `PROVISION_SSL=true` / `SSL_CERTIFICATE_FILE`을 사용하는 설치 주소), 기본적으로 `TLSv1.2 TLSv1.3`을 사용하며 기존 ECDHE 폴백보다 양자 내성 하이브리드 ML-KEM 키 교환 그룹을 우선합니다.

- **기본 하이브리드 그룹:** `X25519MLKEM768`, `SecP256r1MLKEM768`, `SecP384r1MLKEM1024`(기존 X25519 / NIST P-256 / P-384와 결합된 NIST FIPS 203 ML-KEM)이며, 하이브리드 그룹을 광고하지 않는 클라이언트에는 `X25519`, `prime256v1`, `secp384r1`, `secp521r1`로 자동 폴백됩니다.
- **엄격한 TLS 1.3 또는 사용자 지정 그룹:** TLS 1.2를 비활성화하려면 `NGINX_SSL_PROTOCOLS="TLSv1.3"`(Helm에서는 `nginx.sslProtocols: "TLSv1.3"`)을 설정하고, OpenSSL 그룹 목록을 조정하려면 `NGINX_SSL_ECDH_CURVE`(Helm에서는 `nginx.sslEcdhCurve`)를 재정의하세요. 더 이상 사용되지 않는 프로토콜(`TLSv1`, `TLSv1.1`, `SSLv3`)은 허용되지 않습니다. The ingress offers only the groups the OpenSSL its nginx links knows, in your order, and its log names any it left out, such as the ML-KEM groups before OpenSSL 3.5, or a typo: with none it knows, it offers `auto`, OpenSSL's own choice.
- **가시성 및 검증:** 인그레스 액세스 로그의 모든 HTTPS 항목에 `tls_proto`, `tls_cipher`, `tls_group`(`$ssl_curve`)이 기록되므로 기존 ECDHE 대비 하이브리드 ML-KEM 협상 비율을 감사할 수 있습니다. OpenSSL 3.5 이상으로 라이브 엔드포인트를 테스트할 수도 있습니다.

```bash
openssl s_client -connect oneuptime.example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -E 'Protocol|Cipher|Negotiated TLS1\.3 group'
```

이는 지금 수집 후 나중에 복호화(harvest-now, decrypt-later)하는 위협으로부터 TLS 1.3 키 합의를 보호합니다. X.509 서버 인증서는 공개 CA와 브라우저의 양자 내성 서명 표준화 전까지 기존 방식(ECDSA/RSA)을 유지하며, 위의 FIPS 140 안내도 그대로 적용됩니다.

## 체크리스트

| 요구 사항 | 충족되는 곳 |
| --- | --- |
| root 없이, 권한 상승 없이, capability를 제거한 채 실행되는 컨테이너 | Helm 차트의 기본값, 그리고 데이터베이스, 프로브, 글로벌 Runner에는 `platform.preset: restricted` |
| 필요하지 않은 아웃바운드 연결 없음 | 에어갭용 값과 네트워크 정책 |
| 암호화된 전송 | 로드 밸런서나 인그레스의 TLS |
| 중앙 로그인, 다단계 인증 | **로그인에 SSO 필수**를 켠 SSO, ID 공급자의 인증 요소 |
| 계정 수명 주기 | ID 공급자의 SCIM |
| 세션 제한 | 세션 길이 |
| 변조할 수 없고 중앙에 보관되는 감사 기록 | 감사 로그와 감사 로그 내보내기 |
| 출처가 확인된 소프트웨어 | 이미지와 차트 서명, SBOM, 취약점 보고서 |
| 읽을 수 있는 파일 밖에 보관하는 시크릿 | 소유자만 읽을 수 있는 `config.env`, Docker 시크릿이나 CSI 시크릿 볼륨과 함께 쓰는 `NAME_FILE` 설정 |
| FIPS 140 검증 암호화 | 위와 같이 로드 밸런서, 인그레스, 스토리지 |

## 다음 단계

:::cards
- [NIST SP 800-53 통제 매핑](/docs/self-hosted/nist-800-53): 각 통제 계열과, OneUptime이 다루는 것과 직접 책임지는 것.
- [공급망 보안](/docs/self-hosted/supply-chain-security): 실행하기 전에 모든 이미지와 차트를 확인합니다.
- [에어갭 설치](/docs/installation/air-gapped): 인터넷이 없는 네트워크로 릴리스를 반입합니다.
:::
