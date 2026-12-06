# Docker Compose

Docker Compose로 완전한 무료 OneUptime 인스턴스를 Linux 서버 한 대에서 실행합니다. 이 페이지는 새 서버에서 인스턴스가 실행되기까지를 안내한 뒤 HTTPS, 프로덕션 강화, 백업, 업데이트, 제거를 다룹니다. 대신 OneUptime 자체의 코드를 개발하려면 [로컬 개발](/docs/installation/local-development) 을 참조하세요.

:::cards
- [OneUptime 설치](#oneuptime-설치): 새 서버에서 첫 계정까지 다섯 단계.
- [HTTPS 설정](#https-설정): OneUptime이 인증서를 받게 하거나, 직접 운영하는 프록시를 앞에 둡니다.
- [프로덕션 체크리스트](#프로덕션-체크리스트): 실제 트래픽이 들어오기 전에 정리할 것.
- [OneUptime 업데이트](#oneuptime-업데이트): 최신 릴리스로 옮깁니다.
:::

## 작동 방식

Docker Compose는 OneUptime의 모든 부분을 서버의 컨테이너로 실행합니다. 모든 트래픽은 `ingress` 컨테이너로 들어오며, 이 컨테이너가 `app`으로 라우팅합니다. 앱은 데이터를 PostgreSQL, ClickHouse, Valkey에 보관합니다. 함께 제공되는 프로브가 모니터의 검사를 실행하고 ingress를 통해 결과를 보고합니다.

```mermaid title="Docker Compose 배포"
flowchart TB
    Users["사용자와 에이전트"]
    Proxy["직접 운영하는<br/>리버스<br/>프록시(선택)"]
    Targets["모니터링하는<br/>사이트"]
    subgraph Server["서버"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1"]
        Runner["global-runner"]
        subgraph Data["데이터 저장소"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
            VK[("valkey")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"프록시 없이"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    App --> VK
    Probe -->|결과| Ingress
    Runner -->|작업| App
    Probe -->|검사| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| 서비스 | 이미지 | 하는 일 |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | 포트 80과 443으로 들어오는 모든 트래픽을 받아 앱으로 라우팅합니다. OneUptime이 인증서를 관리할 때 HTTPS를 제공합니다. |
| `app` | `oneuptime/app` | 대시보드, API, 상태 페이지, 텔레메트리 수집, 백그라운드 워커. |
| `probe-1` | `oneuptime/probe` | 모니터의 검사를 실행하는 글로벌 프로브. 호스트의 네트워크를 사용합니다. |
| `global-runner` | `oneuptime/runner` | 모든 프로젝트의 런북 JavaScript 단계와 OneUptime AI의 코드 수정을 실행하는, 함께 제공되는 글로벌 Runner. |
| `postgres` | `postgres:17` | 구성과 상태: 모니터, 인시던트, 사용자. `postgres` 볼륨에 저장됩니다. |
| `clickhouse` | `clickhouse/clickhouse-server:26.7.38.18` | 텔레메트리: 로그, 메트릭, 트레이스, 예외. `clickhouse` 볼륨에 저장됩니다. |
| `valkey` | `valkey/valkey:9.1-alpine` | 캐시와 큐. `VALKEY_APPEND_ONLY=yes`로 설정하지 않으면 디스크에는 아무것도 보관하지 않습니다. 설정하면 큐에 있는 작업과 이미 받은 텔레메트리를 `valkey` 볼륨에 보관해 재시작 후에도 유지합니다. |

A new install runs `postgres:17`: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION` runs `postgres:15` until `npm run upgrade-postgres` moves it to PostgreSQL 17 and the `postgres-17` volume, as [Move PostgreSQL to a newer major version](#move-postgresql-to-a-newer-major-version) describes. The standalone quickstart runs `postgres:15`.

> [!NOTE]
> `valkey` 서비스는 Redis 7.2의 BSD 라이선스 포크인 [Valkey](https://valkey.io)를 실행하며, `config.env`의 `VALKEY_*` 설정으로 구성합니다. Redis 프로토콜을 쓰는 서버라면 무엇이든 동작합니다. 원한다면 관리형 Redis로 `VALKEY_HOST`를 지정하세요. 이 설정들은 13.0.0까지 `REDIS_*`라는 이름이었습니다. 예전 이름도 계속 읽히고, 컨테이너는 여전히 호스트 이름 `redis`에도 응답하며, `npm run update`는 이를 다시 쓰지 않으므로 이전 `config.env`는 수정할 필요가 없습니다.

대규모 프로덕션이나 고가용성이 필요한 경우에는 대신 Kubernetes에서 [Helm 차트](https://artifacthub.io/packages/helm/oneuptime/oneuptime)를 사용하세요. Docker Compose는 서버 한 대에서 각 서비스를 하나씩만 실행합니다. See [Move OneUptime](/docs/installation/move) to carry an installation over, with its data and its keys.

## 요구 사항

서버 크기는 그 위에서 무엇을 실행할지에 따라 고르세요. 메모리와 디스크를 좌우하는 것은 텔레메트리(로그, 메트릭, 트레이스)입니다. 데이터 양을 알게 되면 [사이징 및 용량 계획](/docs/installation/sizing)을 참고하세요.

| | 권장 | 홈랩 최소 사양 |
| --- | --- | --- |
| **메모리** | 16 GB | 8 GB |
| **CPU** | 8코어 | 4코어 |
| **디스크** | 400 GB | 20 GB |
| **시스템** | Ubuntu 22.04, 또는 Debian, Ubuntu, RHEL 기반의 다른 Linux | 동일 |
| **아키텍처** | x86-64(`amd64`) 또는 ARM(`arm64`) | 동일 |

홈랩 최소 사양은 개인용과 실험용에 알맞습니다. Raspberry Pi에서 OneUptime을 실행하는 사용자도 있습니다.

Docker keeps OneUptime's databases under its data root, `/var/lib/docker`, on the system disk unless you move it. When the server's large disk is another one, see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk) before the first start.

다음도 필요합니다.

- **Docker**와 **Docker Compose v2** 플러그인(`docker compose` 명령).
- **Git**, OneUptime을 가져오는 데 씁니다.
- **Node.js와 npm**, Docker Compose를 감싸는 `npm start`와 `npm run update` 스크립트를 실행합니다.
- 서버에서 **비어 있는 포트 80과 443**. 아래 표에 OneUptime이 호스트에서 사용하는 모든 포트가 나와 있습니다.

| 호스트 포트 | 사용하는 곳 | 설정 | 용도 |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | 대시보드, API, 텔레메트리 수집, Let's Encrypt 검증. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | OneUptime이 인증서를 관리할 때 인스턴스의 HTTPS, 그리고 사용자 지정 도메인의 상태 페이지와 대시보드. |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | `npm run backup`과 `restore.sh`가 서버 자체에서 PostgreSQL에 접근하게 합니다. `127.0.0.1`에만 게시됩니다. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | 프로브 자체의 서버. 서버 바깥에서는 필요하지 않습니다. |

설치 과정을 보여 주는 [동영상](https://youtu.be/j1SWmMW2oL4)도 있습니다.

## OneUptime 설치

새 Ubuntu, Debian 또는 RHEL 계열 서버에서는 명령 하나로 아래 단계를 대신 실행할 수 있습니다. 없는 Docker, Git, Node.js를 설치하고, release 브랜치를 `oneuptime` 폴더에 클론하고, 사람들이 사용할 주소를 물은 다음 `npm start`를 실행합니다.

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

관리자 계정의 이메일과 비밀번호, 메일 서버도 묻습니다. 둘 다 Enter로 건너뛸 수 있습니다. OneUptime이 올라오면 `npm run finish-setup`을 실행합니다. 이 명령은 관리자 계정, HTTPS, 이메일(관리자에게 테스트 이메일 발송 포함), 프로브, 백업을 확인하고, Let's Encrypt 인증서처럼 저절로 준비되는 것을 몇 분 동안 기다립니다. 마지막에는 끝나지 않은 항목마다 할 일을 알려 주는 요약 하나를 보여 줍니다. 다시 확인하려면 `oneuptime` 폴더에서 `npm run finish-setup`을 실행하세요.

cloud-init 등에서 질문 없이 설치하려면 답을 환경 변수로 넘기세요. 설치 스크립트 맨 위의 주석에 모두 나와 있습니다. 다음 명령은 Let's Encrypt HTTPS, 관리자 계정, 이메일을 설정하고 가입을 끕니다.

```bash
curl -fsSL https://oneuptime.com/install.sh | \
  ONEUPTIME_HOST=oneuptime.example.com \
  ONEUPTIME_HTTPS_MODE=letsencrypt \
  ONEUPTIME_FIRST_ADMIN_EMAIL=admin@example.com \
  ONEUPTIME_FIRST_ADMIN_PASSWORD='a passphrase of 15 characters or more' \
  ONEUPTIME_SMTP_HOST=smtp.example.com \
  ONEUPTIME_SMTP_USERNAME=alerts@example.com \
  ONEUPTIME_SMTP_PASSWORD='your mail password' \
  ONEUPTIME_DISABLE_SIGNUP=true \
  bash
```

On a server with systemd, the installer also has Docker start at every boot (`systemctl enable docker`), so OneUptime comes back after a reboot.

프로덕션에서는 이 방법으로 OneUptime을 실행하세요. 설치 프로그램이 아래의 [전체 저장소 설치](#전체-저장소-설치)를 구성하며, `npm run update`, `npm run backup`, `npm run restore`, `npm run doctor`가 그 운영을 맡습니다. [독립 실행 빠른 시작](#독립-실행-빠른-시작-클론-없음-nodejs-없음)은 OneUptime을 체험해 보기 위한 것입니다.

### 독립 실행 빠른 시작 (클론 없음, Node.js 없음)

빠른 시작은 파일 하나로 OneUptime을 실행하며, 체험용입니다. 의지할 서버에는 위의 설치 프로그램을 사용하세요. 빠른 시작에는 전체 설치의 도구가 하나도 없습니다:

- `npm run update`: 새 설정을 추가하고, 변경된 기본값을 적용하며, 업데이트가 메이저 버전을 건너뛰기 전에 멈춥니다. 대신 [빠른 시작 업데이트](#빠른-시작-업데이트)에서 파일을 다시 내려받습니다.
- `npm run backup`과 `npm run restore`, 그리고 Admin Dashboard의 서버 설정이 그 백업에 대해 보여 주는 내용: 대신 [빠른 시작 백업](#빠른-시작-백업)에서 직접 합니다.
- `npm run doctor`, 그리고 `npm start`가 OneUptime을 시작하기 전후에 하는 점검.
- 서버에 맞춘 메모리 한도: 메모리가 16 GB 미만이면 파일 머리글에 나온 대로 `.env`에 직접 설정하세요.
- low-RAM 및 scale 오버레이, 함께 제공되는 ClamAV, Valkey의 append-only 파일(`VALKEY_APPEND_ONLY`).

Compose v2 플러그인이 포함된 Docker가 이미 설치되어 있고 저장소를 클론하거나 호스트에 Node.js를 설치하지 않고 OneUptime을 시작하려는 경우, 독립형 `compose.quickstart.yml` 파일을 프로브의 seccomp 프로필과 함께 내려받아 그 폴더에서 실행하세요.

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

첫 실행 시 `init-secrets`가 무작위 256비트 시크릿을 영구 Docker 볼륨에 생성해 재시작 시 자동으로 재사용되며, ClickHouse 설정도 Compose 파일 안에 직접 포함되어 있습니다. 프로브는 합성 모니터의 브라우저를 전체 설치와 같이 잠근 상태로 실행하며, 그 seccomp 프로필은 `compose.quickstart.seccomp.json`에 있습니다. 이 파일을 같은 폴더에 두세요. 없으면 시작은 아무것도 바꾸기 전에 멈춥니다.

사용자 지정 `HOST`, HTTPS, 포트, 이메일 또는 직접 만든 시크릿을 사용하려면 `compose.quickstart.yml` 옆에 표준 `.env` 파일을 두고 `docker compose -f compose.quickstart.yml up -d`를 다시 실행하세요. [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env)에 있는 앱, 인그레스, 프로브, 러너의 설정은 모두 그곳에서 작동하며, 기본값도 전체 설치와 같습니다. `$`나 `#`가 들어간 값은 `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`처럼 작은따옴표로 감싸세요. 감싸지 않으면 Compose는 `$`를 변수의 시작으로, `#`를 주석의 시작으로 읽습니다.

Then create the admin account with the sign-up link the app writes to its log once it is up: only that link, which holds the server's setup token, can create the first account. This finds it:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

### 전체 저장소 설치

:::steps
### release 브랜치 클론

`release` 브랜치에는 최신 릴리스의 파일이 있습니다.

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### config.env 만들기

OneUptime의 모든 설정은 `config.env`에 있습니다. 예제에서 시작하세요.

```bash
cp config.example.env config.env
```

### 호스트 이름 설정

`config.env`를 열고 `HOST`를 사람들이 OneUptime에 접근할 때 쓸 도메인 이름이나 IP 주소로 설정합니다. `http://`는 붙이지 않습니다. `localhost`는 자신의 컴퓨터에서 OneUptime을 시험해 볼 때만 그대로 두세요. IPv6 주소는 웹 주소처럼 대괄호로 묶고, 포트가 있으면 그 뒤에 붙입니다: `HOST=[2001:db8::1]:8080`.

```ini title="config.env"
HOST=oneuptime.example.com
```

### OneUptime 시작

:::tabs
@tab npm
```bash
npm start
```
@tab Docker CLI
```bash
sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d
```
처음 시작하기 전에 [임의의 비밀 값 생성](#임의의-비밀-값-생성)에 나온 대로 자리 표시자 비밀 값을 직접 바꾸세요. 이 작업을 대신해 주는 것은 `npm start`뿐입니다.
:::

`npm start`는 먼저 서버를 확인합니다. Docker, 메모리, 디스크 공간, OneUptime이 쓰는 포트, 그리고 `HOST`입니다. OneUptime이 동작하지 못하게 할 문제가 있으면 멈추고 무엇을 바꿔야 하는지 알려 줍니다. 그다음 `config.env`의 자리 표시자 비밀 값마다 고유한 임의 값을 넣고, OneUptime을 시작한 뒤 모든 부분이 응답할 때까지 기다립니다. 첫 시작에는 몇 분이 걸립니다. Docker가 이미지를 내려받고 OneUptime이 데이터베이스를 만들기 때문입니다. 마지막에 열 주소와 함께 다음을 출력합니다: **OneUptime is up!**

### 첫 계정 만들기

Open the sign-up link `npm start` prints after **OneUptime is up!**, such as `http://localhost/accounts/register?setup=...`, and sign up. 새 인스턴스의 첫 계정은 마스터 관리자가 되며, `/admin`에서 Admin Dashboard를 열 수 있습니다. Only a link that holds the server's setup token, `ONEUPTIME_SETUP_TOKEN` in `config.env`, can create that account: a sign-up without it is refused, so nobody who finds your server first can make themselves its admin. `npm run status-check` prints the link again. Once the server has an account, the token is not used.

To create the account without a browser, set `ONEUPTIME_FIRST_ADMIN_EMAIL` and `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 to 100 characters) in `config.env` before the first start: OneUptime creates the account as it starts, and you can then delete the password from `config.env`. The installer at `https://oneuptime.com/install.sh` asks for them.

페이지에 접근할 수 있는 사람은 누구나 여러분 다음에 가입할 수 있습니다. 이를 막으려면 Admin Dashboard를 열고 **설정 > 인증**으로 가서 **가입 허용**을 끄세요. 프로젝트에 초대한 사람은 여전히 계정을 만들 수 있습니다. To have sign-up off from the first start, set `DISABLE_SIGNUP=true` in `config.env` before it: OneUptime reads it once, while the server is new, and the switch decides from then on.

그다음 `/admin/setup`에서 서버 설정을 마칩니다. 여기서 이메일, SMS, 전화를 설정하고 테스트합니다: [서버 설정 마치기](/docs/installation/self-hosting-guide#서버-설정-마치기)를 참고하세요.
:::

### 임의의 비밀 값 생성

`config.example.env`에는 모든 비밀 값이 GitHub에 공개된 자리 표시자로 들어 있습니다. `npm start`는 무엇이든 시작하기 전에 각각에 고유한 임의 값을 넣고, 채운 설정의 이름을 알려 줍니다.

| 설정 | 보호하는 것 |
| --- | --- |
| `ONEUPTIME_SECRET` | OneUptime 내부 서비스 간의 호출. |
| `ENCRYPTION_SECRET` | 통합 토큰과 SMTP 비밀번호처럼 OneUptime이 저장하는 비밀 값과, OneUptime이 발급하는 로그인 토큰. |
| `DATABASE_PASSWORD`, `CLICKHOUSE_PASSWORD`, `VALKEY_PASSWORD` | 세 데이터 저장소. |
| `REGISTER_PROBE_KEY` | 인스턴스에 프로브를 등록하는 일. |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` | Docker Compose가 실행할 수 있는 글로벌 프로브(기본적으로 `probe-1`이 실행됩니다). |
| `GLOBAL_RUNNER_KEY` | 모든 프로젝트의 JavaScript 단계와 AI 코드 수정을 실행하는, 함께 제공되는 글로벌 Runner. |
| `ONEUPTIME_SETUP_TOKEN` | Creating a new server's first account, its admin: only a sign-up link that holds it can. Not used once the server has an account. |

> [!IMPORTANT]
> Keep the secrets once OneUptime has started. PostgreSQL takes its password only when it creates its database, and changing `ENCRYPTION_SECRET` alone later makes every value encrypted with the old one unreadable: rotate it with `npm run rotate-encryption-secret` instead, which encrypts every stored value again with the new key. That is why `npm start` sets `DATABASE_PASSWORD` and `ENCRYPTION_SECRET` only on a new install, before PostgreSQL creates its database.

Docker CLI를 쓴다면 처음 시작하기 전에 자리 표시자를 직접 바꾸세요.

```bash
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

마지막 명령은 `0`을 출력합니다. 남은 자리 표시자가 없다는 뜻입니다. 이 반복문은 모든 Linux 서버에 있는 GNU `sed`를 사용합니다.

## HTTPS 설정

HTTPS를 추가하는 두 가지 방법 중 하나를 고르기 전까지 OneUptime은 일반 HTTP로 제공됩니다.

| | OneUptime이 인증서를 받게 하기 | 직접 운영하는 리버스 프록시 사용 |
| --- | --- | --- |
| **TLS 종료 위치** | OneUptime의 `ingress`. 무료 Let's Encrypt 인증서를 스스로 갱신합니다 | 여러분의 프록시: Caddy, Nginx 또는 로드 밸런서 |
| **필요한 것** | 서버를 가리키는 공개 도메인 이름, 그리고 인터넷에서 접근할 수 있는 포트 80과 443 | 프록시와 도메인용 인증서 |
| **설정** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **사용자 지정 도메인의 상태 페이지** | 추가 설정 없이 동작합니다 | 프록시가 그 도메인들도 제공해야 합니다 |

상태 페이지나 대시보드를 사용자 지정 도메인에 둔다면 OneUptime에 TLS를 맡기는 편이 더 간단합니다. ingress가 그 도메인들의 인증서를 직접 주문하고 제공합니다.

`HTTP_PROTOCOL=https`를 설정하면 OneUptime은 HTTPS 링크를 만들고, 로그인 쿠키를 HTTPS에만 두며, 브라우저에 `HOST`에는 HTTPS로만 접속하라고 알립니다. 브라우저는 그 이름의 모든 포트에서 일 년 동안 이를 지킵니다. 따라서 언젠가 `HOST`가 다시 일반 HTTP로 응답해야 한다면, 얼마 전에 미리 `HSTS_MAX_AGE_SECONDS=0`을 `config.env`에 설정하세요. 브라우저는 다음 방문 때 이 규칙을 잊습니다.

### OneUptime이 인증서를 받게 하기

:::steps
#### 도메인이 서버를 가리키게 하기

도메인에 DNS `A` 레코드(IPv6라면 `AAAA`)를 만들고, 값으로 서버의 공개 IP 주소를 넣습니다. `AAAA` 레코드를 만든다면 OneUptime의 IPv6도 켜세요. [방문자 주소](#방문자-주소)를 참고하세요.

#### 인증서 발급 켜기

`config.env`에 다음 값을 설정합니다.

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST`는 도메인 이름이어야 합니다. OneUptime은 IP 주소나 `localhost`에 대한 인증서는 받을 수 없습니다. `LETS_ENCRYPT_ACCOUNT_KEY`를 비워 두면 `npm start`가 자동으로 생성하며, `LETS_ENCRYPT_NOTIFICATION_EMAIL`로 Let's Encrypt 갱신 알림이 발송됩니다.

#### 새 설정으로 다시 시작

```bash
npm start
```

#### HTTPS로 인스턴스 열기

`https://oneuptime.example.com`을 엽니다. OneUptime은 시작할 때 인증서를 주문하고, 그 뒤로 매시간 확인하며 남은 기간이 30일 미만이 되면 갱신합니다. 첫 인증서가 도착하기 전까지(보통 몇 분 안에) ingress는 임시 자체 서명 인증서를 제공하고 브라우저가 경고를 표시합니다.
:::

### Order certificates from another ACME server, or over DNS

OneUptime orders `HOST`'s certificate and the custom domains' from Let's Encrypt, which checks each name by connecting to it on port 80 from the internet. Settings in `config.env` change that:

- **Another ACME server.** `ACME_DIRECTORY_URL` orders them from a certificate authority of your own that speaks ACME, such as step-ca, HashiCorp Vault or Active Directory Certificate Services, which a server without internet access can reach; or from a public one that asks for an external account binding, such as ZeroSSL or Sectigo.
- **`HOST`'s name over DNS (DNS-01).** `ACME_DNS_PROVIDER` proves `HOST`'s name with the TXT record `_acme-challenge.<HOST>`, which OneUptime adds through your DNS provider's API before the check and removes after it, so port 80 can stay closed to the internet. It works with Cloudflare and Amazon Route 53. Custom domains are their owners' names, in zones OneUptime cannot write to: they are still checked on port 80.

Set them besides the settings of [Let OneUptime get a certificate](#let-oneuptime-get-a-certificate), and restart with `npm start`. A `config.env` from before these settings does not have their lines: `npm run update` adds them.

#### Your own ACME server

With step-ca, for example, on a network the internet does not reach:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime connects to the ACME server over HTTPS, so it has to trust the server's certificate: put your certificate authority's root in the file `TRUSTED_CA_CERTIFICATES_FILE` names (see [Trust your own certificate authority](#trust-your-own-certificate-authority)). Without it, the order fails and says so. The ACME server then checks `HOST`'s name on port 80 of the server, or over DNS with `ACME_DNS_PROVIDER`. Browsers trust the certificate when the devices they run on trust your certificate authority, and `npm run doctor` checks it against that file too.

For an ACME server that asks for an external account binding, set the key ID and the HMAC key it shows you, here ZeroSSL's:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime spaces its orders to stay within Let's Encrypt's rate limits only when it orders from Let's Encrypt. A certificate that lives less than 90 days, as step-ca's do (24 hours unless you change it), is renewed, and warned about by **OneUptime Health** and `npm run doctor`, in the same share of its life as a 90-day one: `HOST`'s is renewed in its last third, 8 hours before a 24-hour certificate expires.

#### Prove HOST's name over DNS

With Cloudflare, create an API token in **My Profile > API Tokens** with the **Zone > Zone > Read** and **Zone > DNS > Edit** permissions for the zone that holds `HOST`:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

With Amazon Route 53, give the access key of an IAM user:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

On an EC2 instance, leave the access key empty to use the role of the instance's profile instead, and set the instance's metadata hop limit to 2, so that containers reach it. The IAM user or role needs these permissions:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "route53:ChangeResourceRecordSets",
      "Resource": "arn:aws:route53:::hostedzone/Z0123456789ABCDEFGHIJ"
    },
    {
      "Effect": "Allow",
      "Action": ["route53:GetChange", "route53:ListHostedZonesByName"],
      "Resource": "*"
    }
  ]
}
```

OneUptime waits until Route 53 serves the record on all of its name servers before the ACME server checks it. When an order fails, **OneUptime Health** in the Admin Dashboard says why, as the DNS provider answered: a token or key it does not take, a missing permission, or no zone that holds `HOST`. A record OneUptime cannot remove after an order does no harm: the log names it, and you can remove it by hand.

### Use your own certificate

OneUptime's ingress serves `HOST` over HTTPS with a certificate you already have: one your own certificate authority issued, a wildcard certificate, or one you bought. No proxy goes in front, and nothing is ordered from Let's Encrypt.

:::steps
#### Put the certificate in the certs folder

Copy the certificate, followed by its chain, and its private key into the `certs` folder of the OneUptime folder, and keep the key to its owner:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Both files are in PEM form. The certificate file starts with `-----BEGIN CERTIFICATE-----`: your domain's certificate first, then the certificates of the authorities that issued it, as `fullchain.pem` holds them. The key file starts with `-----BEGIN PRIVATE KEY-----`, or a line like it, and has no passphrase, which the ingress cannot type: `openssl pkey -in key.pem -out key-without-passphrase.pem` writes it without one. A `.pfx` or `.p12` file gives both with `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` and `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git leaves your files in the `certs` folder alone.

#### Name the files in config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

The certificate has to cover `HOST`: its name, or a wildcard such as `*.example.com`. Both paths start with `./certs/`: Docker Compose mounts that folder, read-only, in the ingress, and no other folder of this server. A `config.env` from before these settings does not have the lines: `npm run update` adds them.

#### Restart with the new settings

```bash
npm start
```

`npm start` checks the files first, as the ingress does. It stops when a file is missing, when the key is not the certificate's, when the certificate does not cover `HOST`, has expired or comes after its chain, and when `PROVISION_SSL=true` would order another certificate for `HOST` besides. It says what to change, and which certificate `HOST` is served with when nothing is wrong. `npm run doctor` says the same.

#### Open your instance over HTTPS

Open `https://oneuptime.example.com`. Your browser shows your certificate.
:::

To renew the certificate, copy the new files over the old ones, under the same names. The ingress reads them again every minute and serves the new certificate within a minute or two, with no restart. It serves only a pair that passes its checks: a renewed certificate with the old key, for example, is not served. The ingress then keeps the certificate it has and says why in its log, `docker compose logs ingress`.

**OneUptime Health** in the Admin Dashboard warns 14 days before the certificate `HOST` is served with expires, and emails the server admins. It also says when the ingress serves its temporary certificate instead, which happens when it has never been able to serve yours, and where to look.

The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) mounts no `certs` folder: to use your own certificate, run OneUptime with the installer.

### 직접 운영하는 리버스 프록시 사용

이 단계에서는 OneUptime과 같은 서버에서 프록시를 실행합니다. 프록시가 다른 머신에서 실행된다면 첫 단계를 건너뛰고, 프록시가 이 서버의 포트 80을 가리키게 한 뒤, 클라우드 제공업체의 방화벽으로 포트 80과 443에는 프록시만 닿게 하세요. 프록시를 거치지 않고 OneUptime에 닿는 방문자는 OneUptime이 자신을 세는 주소를 직접 고를 수 있습니다.

:::steps
#### ingress를 포트 80과 443에서 옮기기

프록시에 포트 80과 443이 필요하므로 ingress를 다른 포트로 옮기고, 이 서버의 루프백 주소 `127.0.0.1`에서만 공개해 방문자가 프록시를 통해서만 OneUptime에 닿게 합니다.

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
```

프로브는 호스트의 네트워크를 사용해 `http://localhost`로 OneUptime에 접근합니다. `npm start`가 프로브를 ingress의 새 포트인 `http://localhost:8080`으로 옮기고 그 사실을 알려 줍니다.

#### OneUptime에 프록시 뒤에 있다고 알리기

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https`는 OneUptime이 만드는 링크가 HTTPS를 쓰게 합니다. `TRUSTED_PROXY_HOPS=2`는 여러분의 프록시와 OneUptime의 ingress를 세므로, OneUptime은 IP 허용 목록과 속도 제한에 방문자의 실제 주소를 사용합니다. CDN이나 로드 밸런서처럼 `X-Forwarded-For`에 값을 덧붙이는 프록시가 더 있다면 그 수만큼 하나씩 더하세요.

#### 새 포트로 OneUptime 다시 시작

```bash
npm start
```

`npm start`는 ingress가 이제 수신하는 `127.0.0.1:8080`에서 OneUptime을 확인하고 마지막에 다음을 출력합니다: **OneUptime is up!**

이제 ingress에는 이 서버만 닿습니다. ingress는 호스트 이름으로 요청을 라우팅합니다. 애플리케이션 전체에 도달하는 것은 `HOST`와 `localhost`뿐이고, 주소 `127.0.0.1`을 포함한 다른 이름은 상태 페이지 도메인으로 처리됩니다. 그래서 프록시는 브라우저가 요청한 이름인 `HOST`를 그대로 전달하고, 프로브는 `http://localhost:8080`을 호출하며, `npm start`를 마무리하는 검사는 `npm run doctor`와 마찬가지로 호스트 이름 `localhost:8080`으로 `127.0.0.1:8080`에 연결합니다.

#### 프록시 구성

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
Caddy는 인증서를 직접 받아 갱신하고, HTTP를 HTTPS로 리디렉션하며, WebSocket 연결을 통과시킵니다. 파일을 바꾼 뒤에는 `sudo systemctl reload caddy` 등으로 Caddy를 다시 불러오세요.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Caddy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl;
    server_name oneuptime.example.com;

    ssl_certificate     /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/oneuptime.example.com/privkey.pem;

    # The limits OneUptime's own ingress uses.
    client_max_body_size 50M;
    proxy_read_timeout 300s;
    proxy_send_timeout 300s;

    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $oneuptime_connection_upgrade;

    location / {
        proxy_pass http://127.0.0.1:8080;
    }

    # MCP clients keep a stream open.
    location /mcp {
        proxy_pass http://127.0.0.1:8080;
        proxy_buffering off;
        proxy_read_timeout 120s;
        proxy_send_timeout 120s;
    }
}
```
인증서 경로는 Certbot이 Let's Encrypt 인증서를 두는 위치입니다. 인증서를 다른 곳에서 받았다면 그 경로를 사용하세요. `sudo nginx -t && sudo systemctl reload nginx`로 파일을 확인하고 Nginx를 다시 불러옵니다.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Nginx and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Run Traefik on this server as a service, or in a container with `network_mode: host`, so it reaches `127.0.0.1:8080`. Its static configuration names the entry points, a certificate resolver and a longer read timeout, and a file of dynamic configuration sends `HOST` to OneUptime:

```yaml title="/etc/traefik/traefik.yml"
entryPoints:
  web:
    address: ":80"
    http:
      redirections:
        entryPoint:
          to: websecure
          scheme: https
  websecure:
    address: ":443"
    transport:
      respondingTimeouts:
        readTimeout: 300s

certificatesResolvers:
  letsencrypt:
    acme:
      email: ops@example.com
      storage: /etc/traefik/acme.json
      httpChallenge:
        entryPoint: web

providers:
  file:
    directory: /etc/traefik/dynamic
```

```yaml title="/etc/traefik/dynamic/oneuptime.yml"
http:
  routers:
    oneuptime:
      rule: Host(`oneuptime.example.com`)
      entryPoints:
        - websecure
      service: oneuptime
      tls:
        certResolver: letsencrypt
  services:
    oneuptime:
      loadBalancer:
        servers:
          - url: http://127.0.0.1:8080
```
Traefik gets and renews the certificate itself, passes on the host name, sets `X-Forwarded-Proto` and `X-Forwarded-For` in place of any a visitor sends, and passes WebSocket connections and MCP streams through. From Traefik 3 on, it ends a request it has not read within 60 seconds, such as a long upload: `readTimeout` gives it the 300 seconds of OneUptime's own ingress. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Restart Traefik after you change its static configuration; it reads the dynamic file again by itself.

With Cloudflare's proxy in front of Traefik too, list Cloudflare's addresses under the entry point's `forwardedHeaders.trustedIPs`, so that Traefik keeps the visitor's address Cloudflare sends, and set `TRUSTED_PROXY_HOPS=3`: Cloudflare, Traefik and the ingress.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Traefik and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy reads the certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Keep the `global` section of `/etc/haproxy/haproxy.cfg`, and put these sections after it, in place of the rest:

```text title="/etc/haproxy/haproxy.cfg"
defaults
    mode http
    option forwardfor
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    # WebSocket connections stay open this long while quiet.
    timeout tunnel  1h

frontend oneuptime_http
    bind :80
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
HAProxy passes on the host name as the browser sent it, `option forwardfor` adds the visitor's address to `X-Forwarded-For`, and `timeout tunnel` keeps WebSocket connections open while they are quiet. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts HAProxy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
On Debian and Ubuntu, turn on the modules the site needs:

```bash
sudo a2enmod ssl proxy proxy_http proxy_wstunnel headers rewrite
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # WebSocket connections.
    RewriteEngine On
    RewriteCond %{HTTP:Upgrade} =websocket [NC]
    RewriteRule ^/(.*)$ ws://127.0.0.1:8080/$1 [P,L]

    # MCP clients keep a stream open.
    ProxyPass        /mcp http://127.0.0.1:8080/mcp flushpackets=on
    ProxyPassReverse /mcp http://127.0.0.1:8080/mcp

    ProxyPass        / http://127.0.0.1:8080/
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache adds the visitor's address to `X-Forwarded-For` itself. The certificate paths are where Certbot puts a Let's Encrypt certificate; use your own certificate's paths if it comes from elsewhere. Turn the site on and reload Apache with `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Apache and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare ends TLS at its edge, and `cloudflared` on this server brings each request to the ingress, so no port of this server has to be open to the internet. Create the tunnel with `cloudflared tunnel create oneuptime`, which writes its credentials file, and point `HOST` at it with `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Then move the credentials file to `/etc/cloudflared`, and send `HOST` to the ingress:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Run `cloudflared` on this server as a service, or in a container with `network_mode: host`, so it reaches `localhost:8080`, and restart it after you change the file. In a tunnel you manage from Cloudflare's dashboard instead, route `HOST` to the service `http://localhost:8080` there.

Cloudflare passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It ends a request with error 524 when OneUptime takes more than 100 seconds to answer it, where OneUptime's own ingress waits 300 seconds. It takes request bodies of up to 100 MB on its Free and Pro plans, more than the 50 MB OneUptime's ingress takes.

Cloudflare passes on only the names it serves: status pages, dashboards and forms on their own domains reach the tunnel only as zones of your Cloudflare account, each routed to the tunnel with a rule of its own above the last one, or as custom hostnames of Cloudflare for SaaS.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Cloudflare and the ingress, as `cloudflared` adds no address to `X-Forwarded-For`. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
An Application Load Balancer ends TLS with a certificate from AWS Certificate Manager, and forwards each request to port 80 of this server. As with any proxy on another machine, skip the first step above: the ingress stays on ports 80 and 443, and only the load balancer's security group may reach them. Set up the load balancer with:

- A target group with the protocol `HTTP` and the port `80`, this server as its target, and health checks on the path `/status/live`, which OneUptime answers whatever the host name.
- A listener for `HTTPS` on port 443, with your certificate, that forwards to the target group, and one for `HTTP` on port 80 that redirects to HTTPS.
- An idle timeout of 300 seconds in the load balancer's attributes, in place of 60, as long as OneUptime's own ingress waits for its slowest answers.

The load balancer passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It limits no request body, and OneUptime's ingress refuses one over 50 MB.

`config.env` keeps the settings of the step that tells OneUptime it is behind a proxy: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts the load balancer and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Each of them sends `X-Forwarded-Proto`, which tells OneUptime that a visitor came over HTTPS. Any other proxy has to send it too, or the sign-in cookies of status pages and dashboards on your custom domains are not kept on HTTPS.

#### 프록시를 통해 인스턴스 열기

`https://oneuptime.example.com`을 엽니다. 프록시의 인증서로 제공되는 OneUptime 로그인 페이지가 보여야 합니다.
:::

> [!NOTE]
> 직접 운영하는 프록시 뒤에서는 텔레메트리를 OTLP/HTTP(`/otlp`)로 보내세요. gRPC를 통한 OTLP는 OneUptime 자체의 ingress가 TLS를 종료할 때(`PROVISION_SSL=true`)만 OneUptime에 도달합니다.

### Custom domains behind your own proxy

Status pages, dashboards and forms on their own domains reach OneUptime through your proxy as well, so the proxy has to serve each of those domains over HTTPS. Two setups do that with no change to the proxy when someone adds a domain, and only for a domain whose CNAME record OneUptime has verified:

| | Caddy orders the certificates | HAProxy passes the domains on to OneUptime |
| --- | --- | --- |
| **Who orders a domain's certificate** | Caddy, the first time someone opens the domain | OneUptime, from Let's Encrypt, once the domain is verified |
| **HOST's certificate** | Caddy's | Your proxy's |
| **Settings** | Those of the steps above | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx does neither: it orders no certificates, and while it ends TLS for `HOST` it cannot also pass other names on whole and still name each visitor to OneUptime. Behind Nginx, upload a certificate for each domain under its **추가 필드**, or put Caddy or HAProxy in front of OneUptime instead.

#### Let Caddy order the certificates

Before Caddy orders a certificate for a name it has none for, it asks OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` answers `200` for the domain of a status page, a dashboard or a form whose CNAME record OneUptime has verified, and `404` for any other name, so nobody can make Caddy order certificates for names of their own. Replace the Caddyfile of the steps above with:

```text title="Caddyfile"
{
	on_demand_tls {
		ask http://localhost:8080/status-page-api/custom-domain-allowed
	}
}

oneuptime.example.com {
	reverse_proxy localhost:8080
}

https:// {
	tls {
		on_demand
	}
	reverse_proxy localhost:8080
}
```

Reload Caddy, for example with `sudo systemctl reload caddy`. `config.env` keeps the settings of the steps above, `TRUSTED_PROXY_HOPS=2` included: Caddy replaces any `X-Forwarded-For` a visitor sends with the address it sees.

The first visit to a newly verified domain waits a few seconds while Caddy orders its certificate. A domain verified in the last minute may answer `404` until the minute is over, as OneUptime keeps each answer a minute. Caddy passes each name on as the browser sent it, so OneUptime serves that domain's status page, dashboard or form.

#### Pass the domains on to OneUptime with HAProxy

Here HAProxy ends TLS for `HOST` with its own certificate, and passes every other name on whole to OneUptime's ingress, which orders each domain's certificate from Let's Encrypt and serves it, as it does with no proxy in front. A connection passed on whole has no `X-Forwarded-For` for the proxy to add the visitor to, so HAProxy names each visitor with the PROXY protocol instead, on every connection it opens to the ingress, `HOST`'s included. The ingress then adds the only `X-Forwarded-For` entry OneUptime counts, so `TRUSTED_PROXY_HOPS` goes back to `1`.

The ingress sees HAProxy's connections come from the gateway of OneUptime's Docker network. Print its address:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Put it in `config.env`, in place of `172.18.0.1`, next to the settings of the steps above:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy reads `HOST`'s certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :80
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :443
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host 127.0.0.1:4443 send-proxy-v2

frontend oneuptime_host
    bind 127.0.0.1:4443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem accept-proxy
    mode http
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime_ingress_http

backend oneuptime_ingress_http
    mode http
    server ingress 127.0.0.1:8080 send-proxy-v2

backend oneuptime_ingress_tls
    mode tcp
    server ingress 127.0.0.1:8443 send-proxy-v2
```

Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, then run `npm start`. The ingress now takes only connections that open with the PROXY protocol on ports 8080 and 8443, and `npm start`, `npm run doctor` and the bundled probe reach it on `127.0.0.1:7848` instead (see [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol)).

`npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` A custom domain is served with its own Let's Encrypt certificate within 15 minutes of being verified: its Status column says when.

## Send OTLP over gRPC

The ingress takes OTLP over gRPC without TLS on port 4317 of the server, the OpenTelemetry default, where `ONEUPTIME_OTLP_GRPC_PORT` in `config.env` publishes it. Point an exporter at `oneuptime.example.com:4317` with TLS off, and send your ingestion key in the `x-oneuptime-token` header. In an OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Without TLS, anyone on the network between the exporter and OneUptime can read the ingestion key and the telemetry, so use port 4317 on a network you trust. Over the internet, send gRPC over TLS: to port 443 when OneUptime gets its own certificate (`PROVISION_SSL=true`), or through your own proxy.

### Through your own proxy

Your proxy ends TLS and passes gRPC on to port 4317 as HTTP/2 without TLS. With the proxy on this server, publish the port on the loopback address only, as [Use your own reverse proxy](#use-your-own-reverse-proxy) does:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

Then have the proxy send the OTLP gRPC services there, next to what it sends to OneUptime already:

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	@otlpGrpc path /opentelemetry.proto.collector.*
	reverse_proxy @otlpGrpc h2c://localhost:4317
	reverse_proxy localhost:8080
}
```
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
server {
    listen 443 ssl;
    http2 on;
    server_name oneuptime.example.com;

    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
        # The limit OneUptime's own ingress uses for gRPC.
        client_max_body_size 4M;
    }

    location / {
        proxy_pass http://127.0.0.1:8080;
    }
}
```
Add the `location` and `http2 on;` to the server you already have, and keep its certificate and `proxy_set_header` lines. Nginx before 1.25.1 takes `listen 443 ssl http2;` instead of `http2 on;`.
@tab Traefik
```yaml title="traefik-dynamic.yaml"
http:
  routers:
    oneuptime-otlp-grpc:
      rule: Host(`oneuptime.example.com`) && PathPrefix(`/opentelemetry.proto.collector.`)
      service: oneuptime-otlp-grpc
      tls: {}
  services:
    oneuptime-otlp-grpc:
      loadBalancer:
        servers:
          - url: h2c://127.0.0.1:4317
```
:::

Exporters then send to `oneuptime.example.com:443` over TLS, without `insecure: true`. With the proxy on another machine, point it at port 4317 of this server rather than `127.0.0.1:4317`, and let only the proxy reach that port.

### Close the port

Leave the setting empty in `config.env`, and run `npm start`:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP over HTTP keeps working on `ONEUPTIME_HTTP_PORT`. A `config.env` from before this setting has no line for it, so the port stays closed until `npm run update` adds the line. `NGINX_HTTP2=off` turns gRPC off on this port too.

`npm run doctor` sends the port a call with no key, as an exporter would, and says whether OneUptime answers it.

## 방문자 주소

OneUptime은 방문자가 접속해 오는 주소로 각 방문자를 셉니다. 로그인 제한, 그 밖의 주소별 제한, 상태 페이지와 대시보드의 IP 허용 목록이 모두 이 주소를 읽습니다. 다음 두 구성에서는 이 주소가 방문자 자신의 주소가 되도록 설정이 필요합니다.

| 구성 | 설정 |
| --- | --- |
| 사람들이 IPv6로 OneUptime에 접속함(예: `AAAA` 레코드를 통해) | `docker-compose.override.yml`에서 OneUptime 네트워크의 IPv6 켜기 |
| OneUptime 앞에 직접 운영하는 리버스 프록시가 있음 | `TRUSTED_PROXY_HOPS=2`, 그리고 `127.0.0.1`에 공개한 ingress([직접 운영하는 리버스 프록시 사용](#직접-운영하는-리버스-프록시-사용) 참고) |

OneUptime 네트워크에 IPv6가 없으면 Docker는 IPv6로 온 방문자를 모두 자신의 주소 하나에서 OneUptime으로 넘기고, OneUptime은 이들을 모두 한 명의 방문자로 셉니다. 그러면 한 사람의 로그인 실패로 다른 사람들이 잠길 수 있습니다. IPv6를 켜려면 Docker Engine 27 이상이 필요합니다(`docker version`으로 확인할 수 있습니다).

:::steps
### IPv6 켜기

`docker-compose.override.yml`을 `docker-compose.yml` 옆에 만들거나, 이미 있는 파일에 다음을 추가하세요. `npm start`와 `npm run update`가 이 파일을 읽습니다.

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### OneUptime 다시 시작

```bash
npm stop
npm start
```

OneUptime이 멈췄다가 네트워크에 IPv6가 켜진 상태로 다시 시작합니다. 데이터는 그대로 유지됩니다. 직접 만든 컨테이너(예: 리버스 프록시)가 아직 연결된 네트워크는 Docker가 지울 수 없으니, 먼저 OneUptime 네트워크에서 연결을 끊고 나중에 다시 연결하세요. `npm start`가 `has active endpoints`로 멈추면 연결을 끊고 `npm stop`과 `npm start`를 다시 실행하세요.

### 네트워크 확인

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

`"EnableIPv6": true,`가 출력됩니다.
:::

여러 사람이 같은 사설 네트워크 주소에서 로그인하면 Admin Dashboard의 **OneUptime 상태** 페이지가 이를 알리고, 이를 바꾸는 설정도 알려 줍니다.

### Behind a load balancer that sends the PROXY protocol

A load balancer that ends each connection itself passes every visitor on to OneUptime from its own address, so OneUptime counts all of them as one visitor. Most such load balancers can send the PROXY protocol, which names the visitor at the start of each connection: in DigitalOcean's and Hetzner's load balancer settings it is a switch called **Proxy Protocol**, and on a Linode NodeBalancer the **Proxy Protocol** of each port's configuration.

Turn it on at the load balancer and in `config.env` at the same time. With it on, the ingress takes only connections that open with the PROXY protocol where `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` and `ONEUPTIME_OTLP_GRPC_PORT` publish it, and drops any other:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` are the addresses the load balancer connects to this server from, separated by commas: the range of its private network, or its own addresses. OneUptime takes the visitor's address from the PROXY protocol only on connections from them, and a connection from anywhere else keeps its own. Then run `npm start`, which stops if the switch is on without an address.

Let nothing but the load balancer reach those ports, with your cloud provider's firewall: whoever reaches them from an address you trust can name any address as theirs.

This server's own requests, from the bundled probes, the check that ends `npm start` and `npm run doctor`, go to `127.0.0.1:7848`, where the ingress takes them without the PROXY protocol while it is on; `npm start` points the probes there, and says so. Keep `TRUSTED_PROXY_HOPS` as it is: a load balancer that sends the PROXY protocol adds no `X-Forwarded-For`.

The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) takes both settings in its `.env`. Its probe reaches the ingress by its name on the quickstart's own network, so point it at the port that takes requests without the PROXY protocol there too, with `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` in the same `.env`: otherwise it shows Disconnected and runs no monitor.

To turn it off, empty `INGRESS_PROXY_PROTOCOL` in `config.env`, turn it off at the load balancer, and run `npm start`.

When several people sign in from one private network address, the **OneUptime Health** page of the Admin Dashboard says so, with the setting that changes it.

## Behind an outbound proxy

When this server reaches the internet only through a proxy, three parts of OneUptime need it. Each takes it from a place of its own:

| What reaches the internet | Where its proxy is set |
| --- | --- |
| OneUptime's app and global Runner, and the worker, critical worker and telemetry writer of the scale overlay: email and SMS providers, Slack, Microsoft Teams, webhooks, AI providers and Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY` in `config.env` |
| The probe, for the sites it monitors | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` and `GLOBAL_PROBE_1_NO_PROXY` in `config.env` |
| Docker, as it pulls OneUptime's images | The Docker daemon's own proxy |

Before it pulls anything, `npm start` warns when a proxy is set but the Docker daemon has none, and when your shell has a proxy that `config.env` does not name.

:::steps
### Set the proxy in config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

A user name and password go in the URL, percent-encoded: `http://user:p%40ss@proxy.corp.example:3128` for the password `p@ss`. Name the proxy by an address the containers reach. Inside a container, `127.0.0.1` and `localhost` are the container itself, not this server.

OneUptime's own services are always reached directly. `NO_PROXY` names the other hosts to reach directly, separated by commas: a name, a suffix such as `.corp.example`, or a range such as `10.0.0.0/8`. A `config.env` from before these lines does not have them: `npm run update` adds them.

### Give the Docker daemon the proxy

On Linux, open a drop-in for Docker's service:

```bash
sudo systemctl edit docker
```

Add these lines and save:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Restart Docker. OneUptime's containers stop while it restarts:

```bash
sudo systemctl restart docker
```

`docker info` now shows the proxy as `HTTP Proxy` and `HTTPS Proxy`. On Docker Desktop, set it in Docker Desktop's own settings instead, under Resources, then Proxies.

### Start OneUptime

```bash
npm start
```

The containers are created again with the proxy. `docker compose restart` does not read `config.env` again.
:::

To see what the server uses, open the Support Bundle in the Admin Dashboard. Its `outboundProxy` names the proxy by host and port, never its user name or password, and lists the hosts reached directly whatever `NO_PROXY` says. See [Private Network Access](/docs/self-hosted/private-network-access#behind-an-outbound-proxy) for which connections use the proxy.

## Trust your own certificate authority

OneUptime trusts the public certificate authorities. A server whose certificate your own certificate authority signed is refused until OneUptime trusts that authority too: an SMTP relay, an SSO provider, a webhook, a site you monitor, or a proxy that inspects TLS. One setting makes every part of OneUptime trust it.

:::steps
### Put the certificates on the server

Copy the certificate of your certificate authority into the `certs` folder of the OneUptime folder, and let every user of the server read it:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

The file is in PEM form: it starts with `-----BEGIN CERTIFICATE-----`. To trust several authorities, put their certificates one after another in the file. A certificate in DER form converts with `openssl x509 -inform der -in ca.crt -out ca.pem`. Git leaves your files in the `certs` folder alone.

### Name the file in config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

A path that does not start with `/` is read from the OneUptime folder. A `config.env` from before this setting does not have the line: `npm run update` adds it.

### Start OneUptime

```bash
npm start
```

`npm start` checks the file first. It stops when the file is missing or holds no certificate, and says how many certificate authorities OneUptime trusts.
:::

Docker Compose mounts the file, read-only, in the app, the ingress, the probes and the global Runner, and in the worker, the critical worker and the telemetry writer of the scale overlay. Each of them trusts it besides the public certificate authorities: for email, single sign-on, webhooks, AI providers, Let's Encrypt and every monitor. As they start, the probes also give it to the browsers of synthetic monitors. The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) mounts no such file: to trust a certificate authority of your own, run OneUptime with the installer.

Each container reads the file as it starts. After you change what the file holds, restart OneUptime:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` and `NODE_TLS_REJECT_UNAUTHORIZED` in `config.env` reach no container, so they change nothing: `npm run doctor` says so when it finds them. Do not turn certificate checks off to reach such a server. Anyone on the network could then read and change what OneUptime sends.

`TWILIO_CA_BUNDLE`, when set, names the only certificate authorities that OneUptime's requests to Twilio trust: not the public ones, and not yours. Leave it empty, and those requests trust both.

**OneUptime Health** in the Admin Dashboard warns 30 days before one of your certificate authorities expires, and says when one has expired or the file cannot be read. The Support Bundle lists them in `trustedCaCertificates`: the name, issuer, expiry date and fingerprint of each one, never the file itself.

## 프로덕션 체크리스트

Docker Compose는 서버 한 대에서 각 서비스를 하나씩 실행하므로 작은 팀과 홈랩에 알맞습니다. 이에 의존하기 전에 이 목록을 점검하세요.

| 영역 | 할 일 |
| --- | --- |
| **비밀 값** | `config.env`의 어떤 값도 `please-change-this-to-random-value` 자리 표시자로 남아 있지 않습니다. [임의의 비밀 값 생성](#임의의-비밀-값-생성)을 참고하세요. 자리 표시자 `DATABASE_PASSWORD`로 시작한 설치는 [데이터베이스 비밀번호 바꾸기](#데이터베이스-비밀번호-바꾸기)를 참고하세요. |
| **HTTPS** | 사람들이 HTTPS로 OneUptime에 접근하고 `HTTP_PROTOCOL=https`가 설정되어 있습니다. [HTTPS 설정](#https-설정)을 참고하세요. |
| **가입** | 팀의 계정이 갖춰지면 Admin Dashboard의 **설정 > 인증**에서 **가입 허용**을 끕니다. |
| **로그인 링크** | 로그인 페이지에서 로그인 링크를 이메일로 받을 수 있으며, 여기에는 메일 서버가 필요합니다. 원하지 않으면 Admin Dashboard의 **설정 > 인증**에서 **이메일로 보낸 링크로 로그인 허용**을 끕니다. [이메일로 받은 링크로 로그인](/docs/introduction/your-account#이메일로-받은-링크로-로그인)을 참고하세요. |
| **방화벽** | 인터넷에는 포트 80과 443(그리고 SSH)만 열려 있습니다. OneUptime은 PostgreSQL의 포트 5400을 `127.0.0.1`에만 게시합니다. 직접 게시하는 다른 포트는 클라우드 공급자의 방화벽으로 닫으세요. `ufw` 규칙은 Docker가 게시하는 포트에 적용되지 않습니다. |
| **Start at boot** | Docker starts at every boot, so OneUptime comes back after a reboot. On a server with systemd, `systemctl is-enabled docker` prints `enabled`; if it does not, run `sudo systemctl enable docker`. The installer turns this on, and `npm start` and `npm run doctor` say when it is off. |
| **방문자 주소** | Admin Dashboard의 **OneUptime 상태** 페이지가 여러 사람이 한 주소에서 로그인한다고 알리지 않습니다. [방문자 주소](#방문자-주소)를 참고하세요. |
| **백업** | PostgreSQL을 매일 백업하고 사본을 서버 밖으로 옮깁니다. [백업과 복원](#백업과-복원)을 참고하세요. A restore has been rehearsed: see [Disaster Recovery](/docs/installation/disaster-recovery#rehearse-a-restore). |
| **이메일** | OneUptime이 초대와 알림을 보낼 수 있도록 Admin Dashboard의 **설정 > 알림 > 이메일**에 메일 서버가 설정되어 있습니다. [SMTP](/docs/emails/smtp)를 참고하세요. |
| **디스크** | 여유 공간을 지켜봅니다. ClickHouse는 보관하는 텔레메트리에 따라 커집니다([사이징 및 용량 계획](/docs/installation/sizing) 참고). 각 컨테이너의 로그는 최대 50 MB(회전 파일 3개)로 제한됩니다. Docker's data root is on a disk with room to grow: see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk). |
| **업데이트** | OneUptime을 적어도 일주일에 한 번 업데이트합니다. 릴리스는 자주 나옵니다. [OneUptime 업데이트](#oneuptime-업데이트)를 참고하세요. |
| **고가용성** | 필요하다면 Kubernetes의 [Helm 차트](https://artifacthub.io/packages/helm/oneuptime/oneuptime)로 옮기세요. See [Move OneUptime](/docs/installation/move). |

### 데이터베이스 비밀번호 바꾸기

PostgreSQL은 처음 만들어질 때의 비밀번호를 그대로 유지하므로, `config.env`의 `DATABASE_PASSWORD`만 바꾸면 OneUptime이 자신의 데이터베이스에 접속하지 못합니다. 자리 표시자로 시작한 설치에 고유한 비밀번호를 주려면 PostgreSQL과 `config.env`에서 함께 바꾼 다음 OneUptime을 다시 시작하세요.

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

`DATABASE_BACKUP_PASSWORD`와 `DATABASE_RESTORE_PASSWORD`를 설정했다면 여기에도 새 값을 넣으세요.

## 백업과 복원

PostgreSQL holds everything you configure: monitors, incidents, status pages, users. `npm run backup` dumps it to a file in the `Backups` folder, and `npm start` schedules it every night. The Enterprise Edition can also back up PostgreSQL and ClickHouse on a schedule, to storage you own, from the Admin Dashboard: see [Backups](/docs/installation/backups). [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way of backing up can lose, and how to rehearse a restore.

:::steps
### 백업 스크립트에 데이터베이스 비밀번호 알려 주기

`config.env`에서 `DATABASE_BACKUP_PASSWORD`를 비워 두면 `DATABASE_PASSWORD`를 자동으로 재사용합니다(외부 PostgreSQL을 쓰는 경우 전용 비밀번호를 설정하세요).

### 백업 실행

```bash
npm run backup
```

It runs Docker directly without `sudo` and writes `Backups/db-<date>T<time>Z-v<version>.backup`, named for when it started, in UTC, and the OneUptime version that made it. After a good backup it deletes the ones made more than `BACKUP_KEEP_DAYS` days before it (14 by default; 0 keeps them all), and it refuses to start when the folder has less room than the last backup's size and a fifth more, rather than fill the disk the database lives on. Back up `config.env` (especially `ENCRYPTION_SECRET`) separately.

실행할 때마다 결과가 OneUptime에 전달되므로, Admin Dashboard의 서버 설정에 마지막 백업이 언제 끝났는지 표시되고, 백업이 실패했거나 마지막 백업이 일주일보다 오래되었으면 그렇게 표시됩니다. 덤프가 실패한 실행은 그렇게 알리고 오류로 끝나므로 cron 작업도 알 수 있습니다.

### Check the nightly backup

`npm start` schedules `npm run backup` every day at 03:00, this server's time: with a systemd timer, `oneuptime-backup.timer`, when it runs as root, else in `/etc/cron.d/oneuptime-backup`, else in your crontab. Each scheduled run writes what it did to `Backups/backup.log`, and leaves 2 GB free on the disk besides its dump (a tenth of a disk smaller than 20 GB): when there is less room, it makes no dump, and Server Setup says the backup failed for lack of disk space. Where it is a systemd timer, this says when it runs next:

```bash
systemctl list-timers oneuptime-backup.timer
```

In a crontab, `crontab -l` shows it. To back up at another time, set `BACKUP_AT` in `config.env` (such as `BACKUP_AT=01:30`) and run `npm start`. To turn the schedule off, set `BACKUP_SCHEDULE=off` and run `npm start`. `npm run doctor` says when the schedule is missing or out of date, and `npm run doctor -- --fix` puts it back. `npm start` schedules nothing while the Enterprise Edition's scheduled backups are on, or while a cron job of your own runs `npm run backup`. `backup.sh` and `restore.sh` run from their own folder, so `bash /opt/oneuptime/backup.sh` works from any folder.

### Check that a backup restores

A backup that was written is not yet a backup that restores. To check one, run:

```bash
npm run backup -- --verify
```

After the backup, it restores the dump into a scratch PostgreSQL in Docker, with `pg_restore --exit-on-error`, counts its projects, and removes the scratch PostgreSQL. Nothing OneUptime uses changes. When the dump does not restore, the run says why and ends with an error, and the dump is kept. Set `BACKUP_VERIFY=weekly` in `config.env`, and the nightly backup checks its dump once a week, and every night after a check that did not pass.

The check needs free disk space where Docker keeps its data, for a second copy of the database. When there is not enough, or Docker cannot start the scratch PostgreSQL, the check does not run: the run says why and ends with an error, and the backup is kept. Each check tells OneUptime how it went, so Server Setup shows when a backup last restored and how long the restore took. With `BACKUP_VERIFY=weekly` and no check passed in 30 days, Server Setup says the backups are not proven restorable.

### 백업을 서버 밖으로 복사

데이터베이스와 같은 디스크에 있는 백업은 그 디스크를 잃으면 함께 사라집니다.

Set `BACKUP_OFFSITE_DESTINATION` in `config.env`, and `npm run backup` copies each backup it makes there, checks that the copy is the backup's size, and deletes the copies there made more than `BACKUP_KEEP_DAYS` days before it, never the one it just made. It copies with rclone, in the `rclone/rclone` Docker image, so there is nothing to install. Left empty, as it ships, the backups stay on this server only. `BACKUP_OFFSITE_DESTINATION` is one of:

- `s3://my-bucket/oneuptime`: a folder in an Amazon S3 bucket. Put the bucket's region in `BACKUP_OFFSITE_REGION` (`us-east-1` when empty), and an access key in `BACKUP_OFFSITE_ACCESS_KEY_ID` and `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, or neither on a server whose instance role may use the bucket.
- The same in storage that speaks S3, such as MinIO, Cloudflare R2, Backblaze B2 or Wasabi, with its address in `BACKUP_OFFSITE_ENDPOINT`, such as `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: a folder on a server you reach over SSH. The path is from the root of that server, so `sftp://backup@nas.example.com/~/oneuptime` is a folder in the home folder of `backup`, and `nas.example.com:2222` connects to port 2222. It signs in with the private key `BACKUP_OFFSITE_SSH_KEY` names, else `~/.ssh/id_ed25519`, `id_ecdsa` or `id_rsa`, and only to a server whose key is in `~/.ssh/known_hosts`: connect to it once with `ssh` to put it there. These are the files of the user that runs the backup; the nightly backup runs as the user that ran `npm start`.
- `/mnt/nas/oneuptime`: a folder on this server, such as a network share mounted there.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

The key, or the SSH account, needs to write, read, list and delete files there. `npm run doctor` does each of these with a test file, and says which failed, so a mistake shows before the night's backup. The keys and the passphrase are never shown, or written to `Backups/backup.log`. Only the PostgreSQL backup is copied: the ClickHouse backups described below are not.

When a copy fails, the backup stays in the `Backups` folder, the run says why and ends with an error, and Server Setup shows the backup as failing: it says the last backup was not copied off the server. Otherwise Server Setup says whether the last backup was copied off the server, or is on this server only.

To copy `config.env` too, with the `ENCRYPTION_SECRET` a restore needs, set `BACKUP_OFFSITE_INCLUDE_CONFIG=true` and a long passphrase in `BACKUP_OFFSITE_PASSPHRASE`. Beside each backup, `config.env` is copied encrypted with that passphrase, as `config-<date>T<time>Z-v<version>.env.enc`. To read it, with OpenSSL 1.1.1 or later, which asks for the passphrase:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Keep the passphrase somewhere other than this server, such as a password manager: without it, the copy of `config.env` cannot be read.
:::

서버 자신만 PostgreSQL에 접근할 수 있으며, PostgreSQL은 `127.0.0.1`의 포트 5400에서 응답합니다. 다른 컴퓨터에서 백업하려면 그 컴퓨터에서 SSH 터널을 연 다음, 그 컴퓨터 자신의 포트 5400에 연결하세요.

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details PostgreSQL을 사설 네트워크 주소에 게시하기
사설 네트워크의 도구가 터널 없이 PostgreSQL에 접근해야 한다면, 그 네트워크에서 서버가 쓰는 주소에도 별도의 포트로 게시하세요. `docker-compose.yml` 옆에 `docker-compose.override.yml`을 만드세요. `npm start`와 `npm run update`가 이 파일을 읽습니다.

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

`10.0.0.5` 자리에는 서버 자신의 사설 주소를 넣고, 공인 주소는 절대 쓰지 마세요. 그리고 먼저 PostgreSQL에 고유한 비밀번호를 주세요([데이터베이스 비밀번호 바꾸기](#데이터베이스-비밀번호-바꾸기) 참고). 그런 다음 `npm start`를 실행하면 PostgreSQL이 그 주소의 포트 5401에서도 응답합니다.
:::

ClickHouse는 텔레메트리를 Docker 볼륨 `oneuptime_clickhouse`에 보관합니다. PostgreSQL과 함께 ClickHouse를 백업하려면:

- **소규모 인스턴스**: `--with-clickhouse` 옵션을 전달하여(`npm run backup -- --with-clickhouse` 또는 `config.env`에 `BACKUP_CLICKHOUSE=true` 설정) 각 ClickHouse 테이블을 `Backups/clickhouse-<date>T<time>Z-v<version>/`로 내보냅니다.
- **대용량 텔레메트리(네이티브 `BACKUP DATABASE`)**: `config.env`의 `CLICKHOUSE_BACKUP_DESTINATION`을 ClickHouse가 백업을 기록할 위치로 설정하고 `npm run backup -- --clickhouse-native-backup`을 실행합니다(또는 `CLICKHOUSE_NATIVE_BACKUP=true` 설정). `File('clickhouse-{BACKUP}/')`는 별도 설정 없이 백업을 `oneuptime_clickhouse` 볼륨에 보관하고, `S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')`는 서버 밖에 보관합니다. ClickHouse는 행을 스크립트로 거치지 않고 압축해서 기록합니다.

`--with-clickhouse`는 행을 담고 있는 각 테이블을 한 번만 저장하며, 그 위에 만들어진 테이블과 뷰는 저장하지 않습니다. 이들은 OneUptime이 직접 다시 만듭니다. 행은 압축되지 않은 채로 기록되며, 폴더에 공간이 부족하면 실행이 거부됩니다. 두 방법 모두 Security Events의 주소 보관소와 사용자 보관소는 저장하지 않습니다. 이 보관소들은 주소나 사용자가 누구였는지를 30일 동안만 보관합니다.

네이티브 백업의 대상에서 `{BACKUP}`은 덤프의 이름으로 바뀌므로 백업마다 고유한 자리가 생깁니다. ClickHouse는 어떤 백업도 덮어쓰지 않으므로, `{DAY}`가 들어간 대상은 한 달 뒤 그날의 백업이 이미 있을 때 실패합니다. `File(...)` 백업에는 ClickHouse 디스크의 여유 공간이 필요하며, 공간이 부족하면 실행이 거부됩니다. 이 백업은 덤프와 함께 삭제됩니다. S3에 있는 백업은 버킷 자체의 수명 주기 규칙이 삭제할 때까지 남습니다. 키는 명령줄이나 백업이 출력하는 내용에 절대 나타나지 않습니다.

When the ClickHouse part of a run fails, the run ends with an error, and Server Setup shows the backup as failing: it says PostgreSQL was backed up but the ClickHouse backup failed.

PostgreSQL과 함께 ClickHouse를 복원하려면 `npm run restore -- --with-clickhouse`를 실행하세요. 내보낸 데이터를 새 ClickHouse 데이터베이스에 복원한 다음에야 OneUptime의 데이터베이스 자리에 놓으며, 기존 데이터베이스는 구체화된 뷰 없이 `oneuptime_old_<time>`으로 보관합니다. 어느 단계든 실패하면 ClickHouse의 데이터베이스는 그대로 유지됩니다. 복원된 데이터에 문제가 없으면 복원이 끝에 출력하는 명령으로 이전 데이터베이스를 삭제하세요.

대신 네이티브 백업을 복원하려면 `npm run restore -- --clickhouse-native-restore`를 실행하세요. 같은 방식으로 복원됩니다. 백업은 저장 위치를 키 없이 덤프 옆의 `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt`에 기록하므로, S3에 있는 백업은 `CLICKHOUSE_BACKUP_DESTINATION`의 키로 복원됩니다. 백업에 내보낸 데이터가 없으면 `--with-clickhouse`도 이 백업을 복원합니다. 다른 위치에서 복원하려면 위치를 지정하세요: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

To restore PostgreSQL, keep PostgreSQL running and set `DATABASE_RESTORE_*` in `config.env` (leaving `DATABASE_RESTORE_PASSWORD` empty reuses `DATABASE_PASSWORD`). Then run `npm run restore` (or `bash restore.sh`): it restores the newest backup in the `Backups` folder, and before it asks, it shows when that backup was made, how old it is, its size and the version that made it, and lists the five newest. To restore another one, name it: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, or set `DATABASE_RESTORE_FILENAME` to its name. Backups an older release named `db-<day of the month>.backup` restore the same way. Before it asks, it also checks that `ENCRYPTION_SECRET` is the key the backup was encrypted with, and stops when it is not: set `ENCRYPTION_SECRET` to the value it had on the installation that made the backup, then run it again.

The restore stops OneUptime itself, and starts it again at the end, so leave it running. Before it changes anything, it saves the database as it is to `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` skips this). It restores the backup into a new database, brings that up to the version of OneUptime installed, and only then puts it in the place of OneUptime's database, which it keeps as `oneuptimedb_old_<time>`. If a step fails, it says which, and OneUptime's database stays as it was. Once you are happy with the restored data, drop the old database with the command the restore prints at the end.

A backup restores onto the version of OneUptime that made it, or a newer one. To go back to an older version, set `APP_TAG` in `config.env` to it and run `npm run update` first, then restore a backup that version made. With PostgreSQL of your own (`DATABASE_RESTORE_HOST`), its user needs the right to create databases (`ALTER USER <user> CREATEDB;`), and has to own OneUptime's database or be a superuser.

> [!CAUTION]
> `restore.sh` replaces the whole database with the backup: whatever changed since the backup was made is gone from OneUptime. It asks before it starts; check the backup and the database name it shows.

## 필요한 것만 실행하기

많은 서버가 웹사이트를 감시하고 상태 페이지를 게시하는 것처럼 한 가지 일을 위해 OneUptime을 실행합니다. 마스터 관리자는 아무도 쓰지 않는 제품을 서버의 모든 프로젝트에서 한 번에 끌 수 있습니다. Admin Dashboard의 **설정 > 제품**에서 끕니다.

- **프리셋**은 클릭 한 번으로 모든 스위치를 설정합니다. **모니터링 및 상태 페이지**는 모니터, 인시던트, 온콜, 상태 페이지, 예정된 유지 관리를 남기고, **인시던트 대응**은 경고, SLOs, 워크플로, 런북을 더하며, **전체**는 모든 제품을 남깁니다. **제품을 하나씩 선택**에서는 제품 하나를 켜거나 끕니다. 사용자, 팀, 프로젝트 설정은 항상 켜져 있습니다.
- 꺼진 제품은 모든 프로젝트의 **제품** 메뉴, 홈, 검색에서 사라지며, **프로젝트 설정 > 제품**에는 꺼진 것으로 표시됩니다. 그 제품의 페이지로 가는 링크는 이 서버에서 제품이 꺼져 있다는 것과 누가 켤 수 있는지를 알려 줍니다.
- API, 워크플로, Slack·Microsoft Teams·Mattermost 앱은 그 제품의 레코드를 만들거나 바꾸거나 삭제하는 것을 거부하며, AI에게 질문은 그 제품을 제외합니다. 켜져 있는 제품이 다른 제품의 레코드를 보여 주기 때문에 읽기는 계속 작동합니다. 예를 들어 인시던트는 자신의 모니터를 표시합니다.
- OneUptime AI는 해당 제품에 대해 어떤 작업도 시작하지 않습니다. 조사, 포스트모템 초안, 수정, 코드 수정, 인사이트 모두 시작하지 않습니다. 런북이 꺼져 있는 동안에도 런북은 자체 일정, 웹훅, 규칙으로는 실행되지만, 그 밖의 어떤 것도 런북을 시작하지 않습니다. 사람, 자동 복구, OneUptime AI, 보안 플레이북 모두 마찬가지입니다.
- 아무것도 삭제되지 않으며, 이미 실행 중인 것은 계속 실행됩니다. 모니터는 계속 검사하고, 게시된 상태 페이지는 계속 열려 있으며, 수집도 멈추지 않는 한 텔레메트리는 계속 들어옵니다. 다시 켠 제품은 원래 상태 그대로 돌아옵니다.

제품을 코드로 설정하려면 `config.env`의 `SERVER_PRODUCTS`(Helm: `products.onThisServer`)를 `everything`, `monitoring-and-status-pages`, `incident-response` 또는 켜 둘 제품의 키(예: `monitors,incidents,on-call,status-pages`)로 설정합니다. 이 값은 시작값입니다. 관리자가 **설정 > 제품**을 저장하면 저장한 내용이 적용됩니다.

### 모니터링 및 상태 페이지 프로필

웹사이트와 API만 감시하고 상태 페이지를 게시하는 서버라면 `config.env`에 다음 값을 설정한 다음 `npm start`를 실행하세요.

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| 설정 | 하는 일 |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | 모든 프로젝트에서 모니터, 인시던트, 온콜, 상태 페이지, 예정된 유지 관리를 제공합니다. |
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime은 받은 로그, 메트릭, 트레이스, 프로필을 하나도 보관하지 않습니다. 프로브가 전달하는 SNMP 트랩도 로그로 보관되지 않지만, 이를 지켜보는 모니터를 통해 여전히 인시던트와 경고를 만듭니다. 로그, 메트릭, 트레이스, 성능 프로파일, 예외는 꺼진 것으로 표시됩니다. |
| `GLOBAL_RUNNER_REPLICAS=0` | `global-runner` 서비스가 시작되지 않습니다. 이 서비스는 런북과 OneUptime AI의 코드 수정만 사용합니다. |
| `MQTT_INGEST_ENABLED=false` | IoT 기기가 데이터를 보내는 MQTT 리스너가 꺼집니다. |

여섯 개의 서비스는 계속 실행됩니다: `ingress`, `app`, `probe-1`, `postgres`, `clickhouse`, `valkey`. ClickHouse는 남습니다. 모니터가 결과와 로그를 여기에 보관하기 때문입니다. Kubernetes에서는 Helm values에 `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true`, `globalRunner.enabled: false`를 설정합니다.

**필요한 것.** 릴리스 18.3.0을 Docker Compose로 실행하고, 4코어 서버처럼 각 서비스를 같은 CPU 코어 4개로 제한해 측정했습니다. 메모리는 `docker stats`가 보고하는 값으로, 30초 간격으로 다섯 번 잰 값의 평균입니다.

| 서비스 | 유휴 상태 | 모니터 100개 |
| --- | --- | --- |
| `ingress` | 397 MiB | 389 MiB |
| `app` | 623 MiB | 659 MiB |
| `probe-1` | 196 MiB | 173 MiB |
| `postgres` | 186 MiB | 198 MiB |
| `clickhouse` | 550 MiB | 574 MiB |
| `valkey` | 12 MiB | 13 MiB |
| 합계 | 1,964 MiB | 2,006 MiB |

유휴 상태는 OneUptime이 준비되고 10분 뒤, 모니터가 없는 상태입니다. 모니터 100개는 매분 확인하는 Website 모니터 100개와 이를 보여 주는 공개 상태 페이지를 추가하고 30분 뒤입니다. OneUptime이 시작되는 동안에는 1~2분 정도 서비스가 더 많이 사용하며, 합쳐서 최대 3,639 MiB였습니다. 유휴 상태에서는 어떤 서비스도 CPU 코어의 10분의 1 넘게 쓰지 않았습니다.

그 30분 뒤 PostgreSQL 데이터는 189 MiB, ClickHouse 데이터는 322 MiB였고, 대부분이 ClickHouse 자체 로그였습니다. 모니터 확인 결과는 2 MiB 미만이었습니다.

따라서 이 프로필은 CPU 코어 4개와 메모리 6 GB 서버에서 실행되며, 시스템과 Docker, 업데이트를 위한 여유도 남습니다. `ingress`의 nginx는 코어마다 worker를 하나씩 시작하므로 코어가 더 많은 서버에서는 더 많이 사용합니다. 32코어에서는 약 655 MiB였습니다.

프로브 하나는 기본 설정으로 한 번에 최대 50개의 모니터를 확인합니다. worker 5개(`GLOBAL_PROBE_1_MONITORING_WORKERS`)가 각각 10개씩(`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`) 확인합니다. 자리가 나는 대로 더 요청하므로 1분에 50개로 제한되지 않습니다. 매분 확인하는 웹사이트, API, 포트 모니터 252개로 측정한 결과, 모두를 매분 확인했습니다. 위의 측정은 이 기본 설정을 그대로 두었고, 프로브는 모니터 100개를 각각 매분 확인했습니다. 지연되는 프로브는 관리자 대시보드의 OneUptime 상태에 표시됩니다. `config.env`에서 두 설정 중 하나를 높이면 한 번에 더 많이 확인합니다.

## 메모리 제한

Docker의 메모리가 16 GB 미만인 서버에서는 `npm start`가 각 서비스에 자체 메모리 제한을 주고 이를 `config.env`에 기록합니다. 그러면 부하가 몰리는 순간에도 한 서비스가 서버 전체의 메모리를 바닥내는 대신 자신의 제한 안에서 동작합니다. PostgreSQL의 공유 버퍼를 포함하면 제한의 합은 메모리의 약 5분의 4이며, `npm start`는 설정한 내용을 출력합니다.

| 설정 | 제한 대상 | 메모리 중 비율 | 최소 |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | `app`의 Node.js 힙(MB) | 1/4 | 1536 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse(바이트) | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | `probe-1`의 Node.js 힙(MB) | 1/16 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` 전체: Node.js 프로세스와 합성 실행의 브라우저 | — | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | `ingress`의 Node.js 힙(MB) | 1/20 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | `global-runner`의 Node.js 힙(MB) | 1/20 | 384 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT`는 설정되는 모든 서버에서 2048 MB입니다. 프로브와 1.5 GiB까지의 합성 실행 한 번이 들어갈 크기이므로, `probe-1`은 합성 실행을 한 번에 하나씩 하며 시작할 때 로그에 그렇게 남깁니다. 실행 한 번의 브라우저는 보통 600에서 900 MiB이고 실행하는 동안에만 메모리를 쓰므로, 이 제한은 5분의 4에 포함되지 않습니다. `config.env`에 `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` 또는 `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`가 설정되어 있는 동안 `npm start`는 `probe-1`에 제한을 주지 않으며, 시작할 때마다 그렇게 알립니다. 릴리스 18.3.0 이하의 `config.env`는 이 값을 `4`와 `1610612736`으로 설정하는데, 각각 최대 1.5 GiB인 실행 네 개를 동시에 하는 것이라 2048 MB에 들어가지 않습니다. 제한이 설정되게 하려면 둘 다 비우세요.

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. 16 GB 이상이면 아무것도 설정하지 않으며 각 서비스는 자체 기본값을 유지합니다. 저사양 RAM 오버레이를 사용할 때도 오버레이가 각 컨테이너를 직접 제한하므로 아무것도 설정하지 않습니다. 이 설정들이 생기기 전에 설치한 경우 `VALKEY_MAX_MEMORY=2gb`가 `config.env`에 있으며, `npm start`는 이를 유지합니다. 제한의 합이 메모리에 비해 너무 크다고 표시되면 이 설정을 비우세요.

`npm start` also writes the memory it sized the limits for into `config.env`, as `ONEUPTIME_MEMORY_SIZED_FOR`. When Docker's memory moves by more than 5%, as when you resize the server, it sizes again each limit that still has the value it wrote. With 16 GB or more, and without the scale overlay, it empties them, so each service takes its own default again. It prints each limit it changed. A limit you changed stays as you set it; when it is less than half of what `npm start` would give it, `npm start` says so at every start.

제한보다 많은 메모리가 필요한 Node.js 서비스는 로그에 `JavaScript heap out of memory`를 남기고 멈춘 뒤 다시 시작합니다. 재시작을 반복하면 `npm run doctor`가 올려야 할 설정을 알려 줍니다. ClickHouse는 제한을 넘게 될 쿼리를 거부하고, 가득 찬 Valkey는 쓰기를 거부하며, 텔레메트리를 보내는 쪽은 이를 다시 시도합니다. `probe-2` takes `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB`, which `npm start` leaves to you.

With the scale overlay, `npm start` sizes the limits on every server, 16 GB or more too, and the heaps of the overlay's `worker` and `telemetry-writer` services with them. Its Valkey takes `SCALE_VALKEY_MAX_MEMORY`, 4 GB when empty, instead of `VALKEY_MAX_MEMORY`, and PostgreSQL 1 GB of shared buffers. So the others take smaller shares, a heap once for each replica, and ClickHouse takes what is left of 85% of the memory. No heap gets more than 8096 MB, the images' own default.

| Setting | What it limits | Share of the memory | At least |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | The Node.js heap of `app`, in MB | 1/8 | 1536 MB |
| `WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `worker`, in MB | 1/28 | 512 MB |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `critical-worker`, in MB | 1/28 | 512 MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | The Node.js heap of each `telemetry-writer`, in MB | 1/40 | 384 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in bytes | The rest of 85% | 1024 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | The Node.js heap of `probe-1`, in MB | 1/32 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | All of `probe-1`: its Node.js process and its synthetic checks' browsers | 1/8 | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | The Node.js heap of `ingress`, in MB | 1/40 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | The Node.js heap of each `global-runner`, in MB | 1/40 | 384 MB |

On a 16 GB server with both tiers at their two replicas, the limits come to 85% of the memory. `probe-1` runs one synthetic check at a time on a 16 GB server, two at once on 32 GB, and four on 64 GB. When `WORKER_REPLICAS` or `TELEMETRY_WRITER_REPLICAS` runs more replicas and takes the limits past nine tenths of the memory, `npm start` names the setting to lower. Take the overlay out on a server of 16 GB or more, and `npm start` empties the limits it wrote.

## 저사양 RAM 및 확장 프로필

기본 파일을 수정하지 않고 자원이 제한된 호스트나 멀티코어 서버에 맞게 OneUptime 규모를 조정할 수 있도록 `docker-compose.yml`과 함께 두 개의 Compose 오버레이 파일이 제공됩니다.

### 저사양 RAM 오버레이 (4–8 GB 서버)

`docker-compose.low-ram.yml`을 함께 적용하면 컨테이너 메모리를 제한하고 PostgreSQL(`shared_buffers=128MB`, `effective_cache_size=384MB`, `max_connections=100`), Valkey(`VALKEY_MAX_MEMORY=256mb`), ClickHouse 마크 캐시(`64 MiB` / `32 MiB`)를 조정하며 텔레메트리 수집을 끄고 `global-runner`를 건너뜁니다.

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

이 오버레이는 `ingress`를 512 MiB로, 그 안의 nginx를 코어마다 하나가 아닌 worker 2개로 제한하므로 코어가 더 많은 서버에서도 메모리가 더 필요하지 않습니다. 다른 개수를 쓰려면 `config.env`에 `NGINX_WORKER_PROCESSES`를 설정하고 위 명령을 다시 실행하세요. worker 하나는 약 7 MiB를 쓰며, 4개일 때 릴리스 18.3.0에서 `ingress`는 359 MiB를 사용했습니다.

`npm start`, `npm run update` and the other npm scripts add the overlay while `config.env` names it, with a `docker-compose.override.yml` after it when you keep one. `SERVER_PRODUCTS=monitoring-and-status-pages` gives every project the products the overlay is sized for: monitoring, status pages, incidents and on-call. Telemetry ingestion stays off with the overlay, whatever `SERVER_PRODUCTS` says.

Where Docker has less than 8 GB, the installer asks whether to run this profile, and so does `npm start` in a terminal: the answer goes in `config.env`, and `ONEUPTIME_COMPOSE_OVERLAY=none` keeps a no, so neither asks again. To run the full stack, set `ONEUPTIME_COMPOSE_OVERLAY=none`, and `SERVER_PRODUCTS` to the products you want, then run `npm start`. A `config.env` that names the overlay in `COMPOSE_FILE`, as this guide used to say, keeps working.

### 확장 오버레이 및 선택 프로필 (16+ GB 서버)

`docker-compose.scale.yml`을 함께 적용하면 PostgreSQL, ClickHouse, Valkey 메모리 한도를 높이고 필요에 따라 Docker Compose 프로필로 전용 `worker`, `telemetry-writer`, `pgbouncer` 계층을 분리할 수 있습니다.

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Put these in `config.env`, keeping only the profiles you use and their settings from the table below, then run `npm start`. `npm start` and `npm run update` run Compose with `config.env`, so both keep the overlay and its profiles. `COMPOSE_PROFILES` lists every profile you use: with the bundled ClamAV, `COMPOSE_PROFILES=clamav,worker`. They keep a `docker-compose.override.yml` too: Compose reads it by itself only while `COMPOSE_FILE` is unset, so they add it after the files `COMPOSE_FILE` names.

| 프로필 | 추가되는 구성 | 일치하는 `config.env` 설정 |
| --- | --- | --- |
| `worker` | 전용 BullMQ 큐 워커(`WORKER_REPLICAS`, 기본값 `2`). | `app`이 API/UI/수집만 처리하도록 `DISABLE_QUEUE_WORKERS=true`를 설정합니다. |
| `telemetry-writer` | 고정 크기 ClickHouse 팬인 쓰기 계층(`TELEMETRY_WRITER_REPLICAS`, 기본값 `2`). | `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`를 설정합니다. |
| `pgbouncer` | 내부 포트 `6432`의 PgBouncer 트랜잭션 커넥션 풀러. | `DATABASE_HOST=pgbouncer`와 `DATABASE_PORT=6432`를 설정합니다. |

`npm start` stops before it starts anything while `config.env` hands work to a tier that would not run, and says what to add: `DISABLE_QUEUE_WORKERS=true` with no `worker` service would leave the queues to nobody, so no notification would be sent and no scheduled job run. When a tier runs on another server, such as workers that share this server's Valkey, name it in `config.env`, as in `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

`worker` 컨테이너는 큐 워커만 시작하고(`APP_ROLE=worker`), `telemetry-writer` 컨테이너는 텔레메트리 엔드포인트만 시작합니다(`APP_ROLE=telemetry-writer`). 둘 다 API, UI, 문서를 제공하지 않으며 gRPC를 통한 OTLP나 MQTT도 수신하지 않습니다. 둘 중 하나가 API, UI, 문서도 시작하게 하려면 `config.env`에 `WORKER_APP_ROLE=all` 또는 `TELEMETRY_WRITER_APP_ROLE=all`을 설정하세요.

With the overlay, `npm start` sizes each service's memory limit to the server, the heaps of `worker` and `telemetry-writer` included, as the memory limits section above says.

You can also fine-tune datastore limits directly in `config.env` via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE`, and Valkey's memory: under this overlay that is `SCALE_VALKEY_MAX_MEMORY` (`4gb` when empty), not `VALKEY_MAX_MEMORY`.

To keep the overlay and its profiles on through `npm start` and `npm run update`, set them in `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, and `COMPOSE_PROFILES` with the profiles you run, such as `worker,pgbouncer`. `config.example.env` lists every setting the overlay reads.

## Put OneUptime's data on its own disk

PostgreSQL, ClickHouse, Valkey and ClamAV keep their data in Docker volumes, under Docker's data root: `/var/lib/docker` unless you moved it. On most cloud servers that is on the small system disk, even when a larger disk is attached for data, so OneUptime fills the system disk and leaves the larger one empty. `npm start` warns when Docker's data root is on a disk under 100 GB while a larger one is mounted, and `npm start` and `npm run doctor` warn when less than a fifth of its disk is free. To see where Docker keeps its data, and how much room that disk has:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

These steps move Docker's data root, and OneUptime's data with it, to a disk mounted at `/data`: put your disk's mount point in its place. OneUptime is down from the first step until it starts again, and the copy takes longer the more data there is. If Docker uses the containerd image store, images stay in `/var/lib/containerd`, on the system disk: OneUptime's data moves all the same. On a new server there is nothing to copy: before the first `npm start`, set `data-root` as the third step says, then run `sudo systemctl restart docker`.

:::steps
### Stop OneUptime and Docker

In the `oneuptime` folder:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Copy Docker's data to the disk

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` keeps each file's owner and permissions: install it first if the server lacks it. The old data root stays, renamed, until OneUptime runs from the new one.

### Point Docker at it

Set `data-root` in `/etc/docker/daemon.json`. If the file is not there, create it with this:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

If it is, add the `data-root` line inside its braces, with a comma between it and the line before it.

### Start Docker and OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

The second command prints `/data/docker`. If Docker or OneUptime does not start, put things back as they were: run `sudo systemctl stop docker docker.socket`, take the `data-root` line out of `/etc/docker/daemon.json`, run `sudo mv /var/lib/docker.old /var/lib/docker` and `sudo systemctl start docker`, then `npm start`.

### Delete the old copy

Once OneUptime shows your monitors, incidents and telemetry as before:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Grow the disk

When the disk Docker keeps its data on fills, a cloud server can grow it in place while OneUptime runs. Enlarge the disk in your provider's console, then grow its partition and its file system on the server. To see which they are:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

For an ext4 file system on partition 1 of `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

For XFS, grow the file system with `sudo xfs_growfs` and its mount point instead, such as `sudo xfs_growfs /`. A disk with no partitions needs only its file system grown. With LVM, grow the partition, then the physical volume and the logical volume with its file system, such as `sudo pvresize /dev/sda2` and `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` comes with the `cloud-guest-utils` package (`cloud-utils-growpart` on RHEL-based systems).

## OneUptime 업데이트

먼저 백업한 다음 실행합니다.

```bash
git checkout release
npm run update
```

`npm run update`는 `config.example.env`의 새 설정을 `config.env`에 추가하며(직접 넣은 값은 그대로 남습니다), 새 이미지를 받아 OneUptime을 다시 시작합니다. `npm start`처럼 마지막에 다음을 출력합니다: **OneUptime is up!**

다시 시작할 때 Docker는 앱에 멈출 시간으로 1분을 줍니다. 앱은 이 시간 동안 실행 중인 백그라운드 작업을 마치고 가지고 있는 데이터를 저장합니다. 그 1분이 거의 끝날 때까지 실행 중인 작업은 중단되고, 몇 분 뒤 큐가 그 작업을 다시 시작합니다.

`npm run update`는 이미지를 받기 전에 Docker가 이미지를 두는 디스크에 새 이미지를 위한 공간이 있는지 확인합니다. 지금 실행 중인 OneUptime 이미지가 차지하는 만큼에 데이터베이스를 위한 2 GB를 더한 정도입니다. 공간이 부족하면 아무것도 바꾸기 전에 멈추고 얼마나 비워야 하는지 알려 줍니다. `ONEUPTIME_SKIP_DISK_CHECK=true npm run update`는 그래도 업데이트합니다. 새 릴리스가 실행되면 어떤 컨테이너도 쓰지 않는 이전 릴리스의 이미지를 삭제하므로, 업데이트할 때마다 디스크가 차 가지 않습니다. 삭제하는 것은 OneUptime의 이미지와 이 설치가 실행했던 이미지뿐이며, 컨테이너가 쓰는 이미지나 볼륨은 절대 삭제하지 않습니다. 이미지를 남겨 두려면 `npm run update -- --keep-old-images`를 실행하거나 `config.env`에 `ONEUPTIME_KEEP_OLD_IMAGES=true`를 설정하세요. `npm run cleanup`은 실행할 때마다 그 이미지를 삭제합니다.

새 메이저 버전으로 옮길 때(예: 13에서 14로)는 더 많은 작업이 필요할 수 있습니다. 시작하기 전에 [OneUptime 업그레이드](/docs/installation/upgrading)를 읽으세요.

`config.env`의 `APP_TAG=release`는 항상 Community Edition의 최신 릴리스를 받습니다. 한 버전에 머무르려면 `APP_TAG`를 그 번호(예: `14.0.22`)로 설정하세요. Enterprise Edition의 태그는 `enterprise-release`와 `enterprise-14.0.22`입니다.

To follow the stable channel instead, set `APP_TAG=stable` (`enterprise-stable` for the Enterprise Edition) and run `npm run update`: this folder then follows the `stable` branch, which holds the newest release that has been out for a week with no fix release. [Release channels](/docs/installation/upgrading#release-channels) says more.

To move to one release and stay on it, run `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: it checks out that release's files and sets `APP_TAG` to it, so the release's images run with its own files. `npm run update` stops before it changes anything when the update would skip a major version, and prints this command for each major version in turn.

A setting still at a default a later release changed on purpose is no value of yours: `npm run update` sets the new default, or says what changed where the new default changes what OneUptime does, as [Settings whose default changed](/docs/installation/upgrading#settings-whose-default-changed) lists. `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env` keeps the settings it names.

Before it backs anything up or pulls an image, `npm run update` lists the breaking changes between the release that runs and the one it moves to, with the title each release's notes give them, and at a terminal asks whether to go on, as [Breaking changes between releases](/docs/installation/upgrading#breaking-changes-between-releases) says.

### Move PostgreSQL to a newer major version

A new install runs PostgreSQL 17: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION`, as every install made before it, runs PostgreSQL 15, which reaches its end of life on 11 November 2027: OneUptime Health warns from six months before that day. PostgreSQL does not start on data another major version made, so a new image is not enough: the data moves with a dump and a restore, which `npm run upgrade-postgres` does. Back up first, then run it in the `oneuptime` folder:

```bash
npm run backup
npm run upgrade-postgres
```

It stops OneUptime, dumps the database with PostgreSQL 15 into the backups folder, starts PostgreSQL 17 on a new volume, `oneuptime_postgres-17`, restores the dump into it and counts the rows of every table on both sides. When they match, it sets `POSTGRES_VERSION=17` and `POSTGRES_VOLUME=postgres-17` in `config.env` and starts OneUptime on PostgreSQL 17. When a step fails, it removes the new volume and starts OneUptime again on PostgreSQL 15 and the `oneuptime_postgres` volume, which hold your data as they did.

- OneUptime is down while it runs, for as long as the dump and the restore take.
- The disk needs room for the dump and for a second copy of the database.
- On a server with no way to Docker Hub, load the `postgres:17` image with `docker load` first.
- With a PostgreSQL of your own (`DATABASE_HOST`), it changes nothing: upgrade yours as its provider describes.
- The standalone quickstart has no `npm run upgrade-postgres`: `compose.quickstart.yml` runs PostgreSQL 15.

The `oneuptime_postgres` volume and the dump stay. Once OneUptime works on PostgreSQL 17, remove the volume with `docker volume rm oneuptime_postgres`. After the move, going back to a release from before `POSTGRES_VERSION`, with `npm run rollback` or `ONEUPTIME_UPDATE_TO`, stops with nothing changed: that release would start PostgreSQL 15 on the old volume, without what was written since.

## OneUptime 제거

OneUptime을 멈추고 컨테이너와 네트워크를 제거합니다.

```bash
npm run down
```

데이터는 `oneuptime_postgres`와 `oneuptime_clickhouse` 볼륨에 남고, `oneuptime` 폴더에는 `config.env`와 백업이 남습니다. 데이터까지 삭제하려면 다음을 실행합니다.

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

그런 다음 `oneuptime` 폴더를 삭제합니다.

> [!CAUTION]
> `--volumes`는 모든 모니터, 인시던트, 사용자, 텔레메트리를 영구히 삭제합니다. 그중 무엇이든 필요할 수 있다면 먼저 백업하세요.

After `npm run upgrade-postgres`, PostgreSQL's data is in the `oneuptime_postgres-17` volume, and `oneuptime_postgres` keeps the data from before the move until you remove it.

## 독립 실행 빠른 시작 운영하기

이 단계는 [독립 실행 빠른 시작](#독립-실행-빠른-시작-클론-없음-nodejs-없음)용입니다. `compose.quickstart.yml`이 있는 폴더에서 실행하세요. 멈추려면 `docker compose -f compose.quickstart.yml down`을 실행합니다. 데이터는 볼륨에 남으며, `--volumes`를 붙이면 영구히 삭제됩니다.

### 빠른 시작 업데이트

먼저 백업하세요. 그런 다음 `.env`가 그대로 있는 같은 폴더에 두 파일을 다시 내려받고, 새 이미지를 가져와 시작합니다:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

파일은 매번 내려받으세요. 각 릴리스의 설정과 그 기본값이 들어 있으며, 새 이미지에는 그것이 필요합니다. 새 메이저 버전으로 옮기기 전에 [업그레이드](/docs/installation/upgrading)를 읽으세요.

### 빠른 시작 백업

PostgreSQL에는 여러분이 구성한 모든 것이 들어 있습니다. 빠른 시작은 그 열쇠를 `server-secrets`와 `agent-secrets` 볼륨에 보관합니다. OneUptime이 저장하는 비밀번호(SMTP 서버의 비밀번호 등)를 암호화하는 `ENCRYPTION_SECRET`, 데이터베이스 비밀번호, 프로브의 키입니다. 데이터베이스와 키를 `.env`와 함께 한꺼번에 백업하세요:

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

`oneuptime-secrets.tar`를 가진 사람은 덤프의 내용을 읽을 수 있습니다. 둘 다 서버 밖, 여러분만 읽을 수 있는 곳에 보관하세요. ClickHouse의 텔레메트리는 들어 있지 않습니다. 매일(예: cron으로) 백업한 뒤 Admin Dashboard의 서버 설정에서 **이 서버는 백업되고 있습니다**를 확인하세요.

### 빠른 시작 복원

한 번도 시작하지 않은 빠른 시작으로 복원하세요. Docker Compose는 볼륨 이름을 폴더 이름에서 따오므로, 다른 서버의 폴더나 이 서버의 다른 이름의 폴더를 씁니다. [독립 실행 빠른 시작](#독립-실행-빠른-시작-클론-없음-nodejs-없음)에서처럼 두 파일을 그곳에 두고, `.env`, `oneuptime.dump`, `oneuptime-secrets.tar`도 함께 둔 다음 실행합니다:

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

키는 PostgreSQL이 만들어지기 전에 되돌아가므로 PostgreSQL은 이전 데이터베이스 비밀번호로 만들어지고, OneUptime은 이전 서버가 암호화한 것(SMTP 비밀번호 포함)을 읽습니다. 백업은 그것을 만든 OneUptime 버전이나 더 새 버전에 복원할 수 있습니다. 이미 시작한 빠른 시작으로 복원하려면 먼저 `docker compose -f compose.quickstart.yml down --volumes`로 그 데이터를 삭제하세요.

## 설치 확인하기

무언가 동작하지 않으면 `oneuptime` 폴더에서 doctor를 실행하세요.

```bash
npm run doctor
```

잘못된 점을 심각한 것부터 나열하고 각 줄에 정확한 해결 방법을 보여 주며, 마지막에 **Everything looks right.** 또는 고칠 항목의 수를 표시합니다. 모든 컨테이너를 확인하고 실행 중이 아닌 컨테이너의 마지막 로그 줄을 보여 주며, `config.env`, `HOST`가 이 서버에 닿는지, 앞단의 프록시가 호스트 이름과 `X-Forwarded-Proto`를 그대로 전달하는지, `PROVISION_SSL`이 켜져 있을 때의 인증서, 남은 디스크 공간도 확인합니다. 또한 OneUptime이 스스로 보는 상태도 묻습니다. PostgreSQL, ClickHouse, Valkey, 마이그레이션, 대기열, 버전, 그리고 이메일과 프로브 같은 서버 설정 단계입니다. • 표시된 줄은 알아 두면 좋은 정보일 뿐 문제가 아니며 개수에도 들어가지 않습니다. 이 서버에서 꺼져 있는 제품과 그것을 어디서 정했는지입니다. OneUptime이 모르는 이름이 `SERVER_PRODUCTS`에 있으면 살펴볼 항목으로 ! 표시가 붙습니다. `npm start`도 같은 확인으로 끝나며 확인이 필요한 것만 알려 줍니다. The doctor also warns when Docker does not start at boot, so OneUptime would not come back after a reboot, and marks with • a server where it cannot tell.

When a start fails, because Docker Compose could not start a container or OneUptime did not answer in time, `npm start` runs the doctor before it stops: the last thing on screen is what is wrong, with the fix. It still ends with an error, so a script that runs `npm start` stops too. `npm run update` ends with `npm start`, so the same goes for an update.

When OneUptime is not ready, the doctor asks the app what it sees of itself from inside its container, so the answer does not depend on the ingress. When the app is not running, it checks each database from its own container instead: whether PostgreSQL accepts the `DATABASE_PASSWORD` in `config.env`, and if not why, whether Valkey answers and how full it is, and whether ClickHouse answers.

Free disk is checked where Docker keeps its images and, from inside each database's container, on the disk its volume is on, so a volume on another disk and Docker Desktop's virtual machine are checked too. When a disk is nearly full, the fix is `npm run cleanup`, which removes the images of earlier OneUptime releases that no container uses, and never a volume.

각 서비스의 최근 오류도 서비스 이름과 함께 보려면 다음을 실행하세요.

```bash
npm run doctor -- --logs
```

It shows the errors of the last hour, each with its time. To read further back, add how far, such as `--since 6h` or `--since 2d`, or a date, such as `--since 2026-12-01`. An error message in OneUptime that gives a reference names the command that finds it, with the reference filled in. It prints each line that names the reference, with the lines its service logged just before and after, from the last 24 hours unless `--since` says otherwise:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

To let the doctor make the fixes it safely can, run it with `--fix`:

```bash
npm run doctor -- --fix
```

It first fixes `config.env` as `npm start` would: a key or datastore password still at the placeholder from `config.example.env` gets a random value of its own. It keeps the old file as `config.env.bak-<date>-<time>` and writes the new one whole or not at all, so a full disk never leaves it half written. After its checks it names each other fix it can make, with its command, and makes it only when you answer yes:

- start a service that stopped, or has no container;
- recreate the services that use a value it changed in `config.env`;
- point the bundled probes at the ingress, when they call a port it is not published on;
- when a disk is nearly full, remove the images of earlier OneUptime versions that no container uses.

In a script, `npm run doctor -- --fix --yes` makes them all without asking. `--fix` never changes `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` or `SERVER_PRODUCTS`, never removes a volume or any data, never runs, skips or undoes a migration, never moves OneUptime to an older version, and never switches to or from the low-RAM override. For those it says what to do.

✗ 표시된 항목을 고쳐야 하면 종료 코드 `1`로 끝나므로 스크립트에서도 실행할 수 있습니다. Admin Dashboard는 OneUptime이 스스로 보는 상태를 **OneUptime 상태** 맨 위에 보여 주고, Kubernetes에서는 `HelmChart/Public/diagnose.sh`가 출력하고, 이어서 사람들이 여는 주소와 그 인증서도 확인합니다.

OneUptime's background jobs check what it sees of itself every 5 minutes, and keep what they find for 90 days. **OneUptime 상태** shows the last check, with since when each problem has been there and what cleared in the last 24 hours, and its History page shows the last 30 days: when each problem began, when it cleared, and each day's share of checks that found nothing to fix. The History also shows what changed on the server: each `app` or `worker` process that started, with the version it runs, each version change, each migration run, and each save of the server settings, with the names of the settings and who saved them, never their values. A problem that began within 2 hours after a version change, a settings change or a migration run is shown with it. If the last check is more than 15 minutes old, both pages say so: check that the `app` service, or the `worker` service of the scale overlay, is running. Re-check on the page, `npm run doctor` and `diagnose.sh` always check right away.

앱은 시작할 때 다시 시작하는 대신 PostgreSQL, Valkey, ClickHouse가 각각 응답할 때까지 기다립니다. 다시 시도할 때마다 무엇을 기다리는지, 그 이유와 확인할 항목을 로그에 기록합니다. doctor도 같은 원인을 보여 줍니다.

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

그 줄이 가리키는 것을 고친 다음 `npm start`를 실행하세요. 일정 시간이 지나면 앱이 멈추게 하려면 `config.env`의 `DATASTORE_BOOT_WAIT_TIMEOUT_MS`를 그 시간(밀리초)으로 설정하세요.

앱의 코드가 잡지 못한 오류는 앱을 멈추게 하고, Docker가 앱을 다시 시작합니다. 앱은 그 오류가 무엇을 하다 만 상태로 남겼는지 알 수 없기 때문입니다. 멈추기 전에 앱은 최대 10초 동안 마칠 수 있는 일을 마칩니다. 그러면 로그에 `Uncaught exception`으로 시작하는 줄이 남고, 코드의 어디에서 오류가 났는지 알려 줍니다. `npm run doctor -- --logs`도 이 줄을 보여 줍니다. 이런 오류 뒤에도 앱을 계속 실행하려면 `config.env`에 `EXIT_ON_UNCAUGHT_EXCEPTION=false`를 설정하세요.

### Read it from a script

For a script, a scheduled check or a support ticket, the doctor prints its run as one JSON document, and exits with the code it exits with without it:

```bash
npm run --silent doctor -- --json
```

`--silent` keeps npm's own first lines out of the output. The document follows `Scripts/Install/DoctorReport.schema.json` in the `oneuptime` folder:

| Field | What it holds |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` for `diagnose.sh` on Kubernetes, or `quickstart-doctor` for the standalone quickstart's doctor. |
| `version` | The version OneUptime said it runs, or `null` when it did not answer. |
| `checkedAt` | When the doctor ran, in UTC. |
| `target` | What it checked: `kind` (`docker-compose`, `docker-compose-quickstart` or `kubernetes`), with the folder and `HOST`, or the context, namespace, release and host. |
| `findings` | Each finding: its `id`, its `level` (`fix`, `warn`, `note` or `ok`), its `source` (`server` for what OneUptime found of itself, `host` for the doctor's own checks), its `component`, its `title`, its `fix` (or `null`) and its `details`. |
| `skipped` | Each check that could not run, with why: its `id`, `source`, `component`, `title` and `fix`. |
| `summary` | The line the doctor ends with. |
| `exitCode` | `0`, `1` or `2`: the code it exits with. |

Each finding's `id`, such as `disk-low` or `setup-email`, stays the same from version to version, whatever its words say, so match on it, never on `title`. OneUptime's own findings keep the id OneUptime gives them. While `schemaVersion` is `1`, fields and ids may be added, and none is renamed or removed.

For a cron job that should mail only when something is wrong:

```bash
npm run --silent doctor -- --quiet
```

It prints nothing when all is well, and otherwise what needs attention, worst first, each with its fix. `--fix` does not run with `--json` or `--quiet`, as it asks before each fix. On Kubernetes, `diagnose.sh --json` and `diagnose.sh --quiet` do the same, and on the standalone quickstart its doctor does, with `-T` so Docker Compose gives it no terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## Watch OneUptime from outside

OneUptime tells its master admins when its email, its probes or its databases fail, but it tells them from inside. When the server stops, or PostgreSQL, Valkey or the background workers do, nothing inside it can tell anyone. So watch it from somewhere else too: from OneUptime Cloud, from a second OneUptime, or from any uptime service.

### Send a heartbeat

A heartbeat is a request OneUptime sends every minute while it is well: PostgreSQL, ClickHouse and Valkey answer, and a server takes its background jobs. When any of them stops, so do the requests, and whoever watches them is told.

1. On OneUptime Cloud or another OneUptime, [create an Incoming Request monitor](/docs/monitor/incoming-request-monitor#creating-an-incoming-request-monitor) that goes offline when no request comes in, as in [Alert when pings stop](/docs/monitor/incoming-request-monitor#mark-as-offline-if-no-heartbeat-in-10-minutes-a-dead-mans-switch). Copy its heartbeat URL.
2. Put the URL in `config.env`:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Run `npm start`.

On the standalone quickstart, put the same line in the `.env` file beside `compose.quickstart.yml`, and run `docker compose -f compose.quickstart.yml up -d` again.

Each request is a POST of the OneUptime version the server runs, and nothing else. The top of **OneUptime Health** in the Admin Dashboard shows when the last one was sent and what the URL answered. With `SELF_HEARTBEAT_URL` empty, OneUptime sends none.

The requests carry no secret header, so create the monitor in a project that does not [require a secret on every request](/docs/monitor/incoming-request-monitor#require-a-secret-on-every-request): one that does answers them `401`.

### Check its address

`https://<HOST>/status/health` answers `200` while nothing on **OneUptime Health** needs fixing, and `503` while something does, or while OneUptime cannot tell. It needs no sign-in, so it says no more than `ok`, `degraded` or `unknown`. Point an HTTP monitor at it. To watch one part at a time:

| Address | Answers `200` while |
| --- | --- |
| `/status/health` | Nothing on **OneUptime Health** needs fixing. |
| `/status/ready` | The app is ready, and reaches PostgreSQL and Valkey. |
| `/status/database` | PostgreSQL answers. |
| `/status/global-cache` | Valkey answers. |
| `/status/analytics-database` | ClickHouse answers. |

An address answers only while the server does: when the whole server is down, only the heartbeat's silence says so. Use both.

OneUptime's background jobs check what it sees of itself every 5 minutes, and keep what they find for 90 days. **OneUptime Health** shows the last check, with since when each problem has been there and what cleared in the last 24 hours, and its History page shows the last 30 days: when each problem began, when it cleared, and each day's share of checks that found nothing to fix. The History also shows what changed on the server: each `app` or `worker` process that started, with the version it runs, each version change, each migration run, and each save of the server settings, with the names of the settings and who saved them, never their values. A problem that began within 2 hours after a version change, a settings change or a migration run is shown with it. If the last check is more than 15 minutes old, both pages say so: check that the `app` service, or the `worker` service of the scale overlay, is running. Re-check on the page, `npm run doctor` and `diagnose.sh` always check right away.

As it starts, the app waits for PostgreSQL, Valkey and ClickHouse until each one answers, instead of restarting. Each time it tries again, its log says which one it waits for, why, and what to check. The doctor shows the same cause:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Fix what the line names, then run `npm start`. To have the app stop after a time instead, set `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `config.env` to that time in milliseconds.

An error that the app's code does not catch stops the app, and Docker starts it again: the app cannot know what the error left half done. Before it stops, it takes up to 10 seconds to finish what it can. Its log then has a line that starts with `Uncaught exception` and says where in the code the error happened. `npm run doctor -- --logs` shows it. To keep the app running after such an error instead, set `EXIT_ON_UNCAUGHT_EXCEPTION=false` in `config.env`.

## 문제 해결

먼저 `npm run doctor`를 실행하세요. 아래 문제 대부분을 해결 방법과 함께 알려 줍니다.

:::details npm start가 OneUptime을 시작하기 전에 멈춤
`npm start`는 먼저 서버를 확인하고, OneUptime이 동작하지 못하게 할 문제가 있으면 멈춥니다. Docker나 Compose 플러그인이 없거나, Docker가 실행 중이 아니거나 사용자가 쓸 수 없거나, 다른 프로그램이 포트를 쓰고 있거나, `HOST`가 어떤 브라우저도 열 수 없는 주소인 경우입니다. ✗로 표시된 줄마다 무엇을 바꿔야 하는지 나와 있습니다. 고친 다음 `npm start`를 다시 실행하세요. 검사가 서버를 잘못 판단한다면 검사 없이 시작하세요.

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details npm start를 실행하면 Docker가 "permission denied"를 표시함
사용자가 Docker 데몬에 접근할 수 없습니다. 사용자를 `docker` 그룹에 추가한 뒤 로그아웃했다가 다시 로그인하세요.

```bash
sudo usermod -aG docker $USER
```
:::

:::details 포트 80 또는 443이 사용 중이라 ingress를 시작할 수 없음
서버의 다른 프로그램(대개 웹 서버)이 포트를 쓰고 있습니다. `npm start`는 무엇이든 시작하기 전에 포트를 확인하고, 포트를 쓰는 것이 Docker 컨테이너라면 그 이름을 알려 줍니다. 그 프로그램을 멈추거나, ingress를 다른 포트로 옮기고 [직접 운영하는 리버스 프록시 사용](#직접-운영하는-리버스-프록시-사용)에 설명된 대로 그 프로그램을 OneUptime 앞에 두세요.
:::

:::details npm start가 "Maximum retries reached"로 끝남
`npm start` runs the doctor when it ends this way, and prints what it finds below the message: the service that is not ready, the last lines of its log, and the fix. To run it again, in the `oneuptime` folder:

```bash
npm run doctor
```

`npm start`를 마무리하는 검사가 OneUptime이 응답하기 전에 포기했습니다. 이미지를 내려받고 데이터베이스를 만드는 첫 시작은 검사가 기다리는 시간보다 오래 걸릴 수 있습니다. 무엇이 실행 중인지 보고 로그를 읽으세요.

```bash
npm run ps
npm run logs
```

모든 컨테이너가 실행되면 `npm run status-check`로 검사를 다시 실행합니다. 이 검사는 `ONEUPTIME_HTTP_PORT`가 ingress를 공개한 주소와 포트(예: `127.0.0.1:8080`)에서, 서버의 브라우저처럼 호스트 이름 `localhost`로 ingress를 확인합니다. `PROVISION_SSL=true`이면 `STATUS_PAGE_HTTPS_PORT`가 ingress를 공개한 곳에서 `HOST`도 HTTPS로 확인합니다.
:::

:::details 브라우저에 "이 주소에는 OneUptime이 설정되어 있지 않습니다"가 표시됨
OneUptime을 `HOST`가 아닌 주소로 열었습니다. 예를 들어 `HOST`가 아직 `localhost`인데 서버의 IP 주소로 연 경우입니다. 페이지에는 연 주소에 맞는 `HOST` 줄과 그 줄을 복사하는 버튼이 나옵니다. 그 줄을 `config.env`에 넣고 `npm start`를 실행하세요. `HOST`의 주소로 열었는데 프록시가 주소를 전달하지 않았다고 페이지에 나온다면, 브라우저가 요청한 호스트 이름을 그대로 전달하도록 프록시를 설정하세요. Caddy는 기본으로 그렇게 하고, Nginx는 `proxy_set_header Host $host;`로, Apache는 `ProxyPreserveHost On`으로 전달합니다.
:::

:::details 일부 페이지는 열리지만 실시간 업데이트나 업로드가 실패함
`HOST`의 주소로 OneUptime을 여세요. ingress는 호스트 이름으로 요청을 라우팅합니다. 애플리케이션 전체에 도달하는 것은 `HOST`와 `localhost`뿐이고, 서버의 IP 주소처럼 다른 이름은 상태 페이지 도메인으로 처리됩니다. `HOST`를 사람들이 쓰는 이름으로 설정한 다음 `npm start`를 실행하세요.
:::

:::details 가입이나 로그인이 "Page not found"로 실패함
가입 페이지는 열리지만, 가입은 `Page not found - /identity/signup`, 로그인은 `Page not found - /identity/login`으로 실패합니다. 요청이 `HOST`가 아닌 다른 호스트 이름으로 OneUptime에 도달해서 ingress가 이를 상태 페이지의 사용자 지정 도메인으로 라우팅했고, 그곳에서는 OneUptime 자체의 가입과 로그인이 제공되지 않습니다. 다음 두 가지를 모두 확인하세요.

- `HOST`가 사람들이 여는 주소여야 합니다. 포트를 쓴다면 `oneuptime.example.com:8080`처럼 포트까지 포함하세요. 바꾼 다음 `npm start`를 실행하세요.
- OneUptime 앞의 프록시가 브라우저가 요청한 호스트 이름을 그대로 전달해야 합니다. Caddy는 기본으로 그렇게 하고, Nginx는 [직접 운영하는 리버스 프록시 사용](#직접-운영하는-리버스-프록시-사용)에서처럼 `proxy_set_header Host $host;`로, Apache는 `ProxyPreserveHost On`으로 전달합니다.
:::

:::details PROVISION_SSL을 설정한 뒤 브라우저가 인증서 경고를 표시함
Let's Encrypt가 인증서를 발급하기 전까지 ingress는 임시 자체 서명 인증서를 제공합니다. 몇 분이 지나도 경고가 사라지지 않으면 다음을 확인하세요.

- `HOST`가 IP 주소나 `localhost`가 아닌 도메인 이름인지.
- 도메인의 DNS 레코드가 이 서버를 가리키는지.
- Let's Encrypt가 도메인을 검증할 수 있도록 인터넷에서 포트 80에 접근할 수 있는지.

주문이 실패하면 앱은 `CoreSSL:EnsurePrimaryHostCertificate`로 시작하고 이유가 뒤따르는 오류를 기록합니다.

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details ingress 포트를 옮긴 뒤 함께 제공되는 프로브가 연결 끊김으로 표시됨
Admin Dashboard는 **설정 > 모든 프로젝트와 공유 > 글로벌 프로브**에서 프로브를 보여 줍니다. 프로브는 `GLOBAL_PROBE_1_ONEUPTIME_URL`로 OneUptime에 접근하며, 기본값은 `http://localhost`(포트 80)입니다. 이 값이 `localhost`를 가리키는 동안에는 `npm start`가 ingress의 포트로 옮겨 줍니다. 다른 주소로 설정했거나 Docker CLI로 OneUptime을 시작했다면, 이 값을 ingress의 새 포트(예: `http://localhost:8080`)로 설정한 뒤 OneUptime을 다시 시작하세요.
:::

:::details You need one service's DEBUG lines
In the Admin Dashboard, open **OneUptime 상태 > 진단 로그** and raise the log level of one service: the app, the worker, the telemetry writer, the global probes or the global Runner. Choose a level and for how long: 15 minutes, 1 hour or 4 hours. Nothing restarts, so what you are debugging stays as it is. The app, the worker and the telemetry writer log at that level within 10 seconds; the bundled probes and the global Runner do from their next check-in, within a minute. Each goes back to `LOG_LEVEL` by itself when the time is up, or when you choose **Back to LOG_LEVEL now**. **인스턴스 로그** records who raised which level, and when it went back. DEBUG lines can hold sensitive data, so raise the level only as long as you need it.

To keep one service at a level of its own, set its variable in `config.env` and run `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` or `GLOBAL_RUNNER_LOG_LEVEL`, and with `docker-compose.scale.yml`, `WORKER_LOG_LEVEL` and `TELEMETRY_WRITER_LOG_LEVEL`. Empty, each follows `LOG_LEVEL`.
:::

:::details An error message gives a reference
The reference, such as `1a2b3c4d`, is the start of the id of the request that failed, and OneUptime's answer to that request names the whole id in its `X-Request-Id` header. The ingress and the app both write the id on their lines of the request: the ingress at the end of its access line, as `req=` and the id, and the app after the time and level of each line it writes while answering, as `[ref 1a2b3c4d]`. The app writes an error with its stack, on a line of its own that names the reference, so a search of both logs for the reference shows what failed and where:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i -A 20 1a2b3c4d
```

With `LOG_FORMAT=json`, each of the app's lines holds the reference in its `reference` field, and the whole id in `requestId`.

A proxy in front of OneUptime can send an id of its own in `X-Request-Id`, so that its logs name the same request. OneUptime keeps an id that starts with eight hexadecimal digits and goes on with up to 120 letters, digits, dots, dashes, underscores or colons, such as a UUID, and replaces any other id with one of its own.
:::

## 다음 단계

:::cards
- [서버 설정 마치기](/docs/installation/self-hosting-guide#서버-설정-마치기): 이메일, 그다음 SMS와 전화, 각각 테스트와 함께.
- [빠른 시작](/docs/introduction/quickstart): 첫 모니터, 첫 온콜 정책, 첫 상태 페이지.
- [OneUptime 업그레이드](/docs/installation/upgrading): 메이저 버전마다 필요한 작업입니다.
- [자체 호스팅 아키텍처](/docs/self-hosted/architecture): 구성 요소가 어떻게 맞물리는지 설명합니다.
:::
