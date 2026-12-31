# Docker Compose

Docker Compose로 완전한 무료 OneUptime 인스턴스를 Linux 서버 한 대에서 실행합니다. 이 페이지는 새 서버에서 인스턴스가 실행되기까지를 안내한 뒤 HTTPS, 프로덕션 강화, 백업, 업데이트, 제거를 다룹니다. 대신 OneUptime 자체의 코드를 개발하려면 [로컬 개발](/docs/installation/local-development) 을 참조하세요.

:::cards
- [OneUptime 설치](#oneuptime-설치): 새 서버에서 첫 계정까지 다섯 단계.
- [HTTPS 설정](#https-설정): OneUptime이 인증서를 받게 하거나, 직접 운영하는 프록시를 앞에 둡니다.
- [프로덕션 체크리스트](#프로덕션-체크리스트): 실제 트래픽이 들어오기 전에 정리할 것.
- [OneUptime 업데이트](#oneuptime-업데이트): 최신 릴리스로 옮깁니다.
:::

## 작동 방식

Docker Compose는 OneUptime의 모든 부분을 서버의 컨테이너로 실행합니다. 모든 트래픽은 `ingress` 컨테이너로 들어오며, 이 컨테이너가 `app`으로 라우팅합니다. 앱은 데이터를 PostgreSQL과 ClickHouse에 보관합니다. 함께 제공되는 프로브가 모니터의 검사를 실행하고 ingress를 통해 결과를 보고합니다.

```mermaid title="Docker Compose 배포"
flowchart TB
    Users["사용자와 에이전트"]
    Proxy["직접 운영하는<br/>리버스<br/>프록시(선택)"]
    Targets["모니터링하는<br/>사이트"]
    subgraph Server["서버"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1,<br/>browser-runner"]
        Runner["global-runner"]
        subgraph Data["데이터 저장소"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"프록시 없이"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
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
| `browser-runner` | `oneuptime/browser-runner` | `probe-1`이 합성 모니터를 실행하는 브라우저인 Chromium과 Firefox. `probe-1`만 여기에 접근합니다. 직접 실행하는 프로브에는 전용 `browser-runner`가 필요합니다. [합성 모니터 실행](/docs/probe/custom-probe#합성-모니터-실행)을 참고하세요. |
| `global-runner` | `oneuptime/runner` | 모든 프로젝트의 런북 JavaScript 단계와 OneUptime AI의 코드 수정을 실행하는, 함께 제공되는 글로벌 Runner. |
| `postgres` | `postgres:17` | 구성과 상태: 모니터, 인시던트, 사용자. `postgres` 볼륨에 저장됩니다. |
| `clickhouse` | `clickhouse/clickhouse-server:26.8.80.15` | 텔레메트리: 로그, 메트릭, 트레이스, 예외. `clickhouse` 볼륨에 저장됩니다. |
| `valkey` | `valkey/valkey:9.1-alpine` | 여러 OneUptime 서버가 함께 쓰는 캐시입니다. `app`이 하나면 캐시를 자체 프로세스에 보관하므로 이 서비스는 저절로 시작되지 않습니다. `COMPOSE_PROFILES`의 `ha` 프로필이나 확장 오버레이의 아무 프로필이나 이 서비스를 시작합니다. |

새 설치는 `postgres:17`을 실행합니다. PostgreSQL이 처음 시작하기 전에 `npm start`가 `config.env`에 `POSTGRES_VERSION=17`을 설정하기 때문입니다. `config.env`에 `POSTGRES_VERSION`이 없는 설치는 [PostgreSQL을 더 새로운 메이저 버전으로 옮기기](#postgresql을-더-새로운-메이저-버전으로-옮기기)에 나온 대로 `npm run upgrade-postgres`가 PostgreSQL 17과 `postgres-17` 볼륨으로 옮길 때까지 `postgres:15`를 실행합니다. 독립 실행 빠른 시작은 `postgres:15`를 실행합니다.

Valkey가 없으면 `app`은 Valkey가 보관할 것을 자신의 메모리에 보관합니다. 멈출 때 이를 PostgreSQL에 기록하므로 OneUptime을 재시작하거나 업데이트해도 아무것도 잃지 않습니다. 강제로 종료되거나 서버가 고장 나도 호출하려던 사람은 모두 호출됩니다. 몇몇 집계의 마지막 몇 초만 사라지고, 그 순간 로그인하던 사람은 처음부터 다시 합니다. 나중에 OneUptime에 Valkey를 마련하거나 다시 끄면 집계도 함께 옮겨지고, 잃어서는 안 되는 것은 PostgreSQL에 남습니다.

> [!NOTE]
> `valkey` 서비스를 실행하려면 `config.env`에서 `COMPOSE_PROFILES`에 `ha`를 추가하고 `VALKEY_HOST=valkey`로 설정하세요. 이 서비스는 Redis 7.2의 BSD 라이선스 포크인 [Valkey](https://valkey.io)를 실행하며, `VALKEY_*` 설정으로 구성합니다. Redis 프로토콜을 쓰는 서버라면 무엇이든 동작합니다. 원한다면 관리형 Redis로 `VALKEY_HOST`를 지정하세요. 이 설정들은 13.0.0까지 `REDIS_*`라는 이름이었습니다. 예전 이름도 계속 읽히고, 컨테이너는 여전히 호스트 이름 `redis`에도 응답합니다. 이전 `config.env`는 수정할 필요가 없습니다. 그 `VALKEY_HOST`나 `REDIS_HOST`가 `valkey` 서비스를 가리키는데 이를 시작하는 것이 없으면, `npm start`가 그 설정을 비우고 알려 줍니다.

대규모 프로덕션이나 고가용성이 필요한 경우에는 대신 Kubernetes에서 [Helm 차트](https://artifacthub.io/packages/helm/oneuptime/oneuptime)를 사용하세요. Docker Compose는 서버 한 대에서 각 서비스를 하나씩만 실행합니다. 데이터와 키를 포함해 설치를 다른 곳으로 옮기려면 [OneUptime 이전](/docs/installation/move)을 참고하세요.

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

Docker는 OneUptime의 데이터베이스를 데이터 루트인 `/var/lib/docker` 아래에 보관하며, 옮기지 않는 한 이곳은 시스템 디스크에 있습니다. 서버의 큰 디스크가 따로 있다면 처음 시작하기 전에 [OneUptime의 데이터를 전용 디스크에 두기](#oneuptime의-데이터를-전용-디스크에-두기)를 참고하세요.

다음도 필요합니다.

- **Docker**와 **Docker Compose v2** 플러그인(`docker compose` 명령).
- **Git**, OneUptime을 가져오는 데 씁니다.
- **Node.js와 npm**, Docker Compose를 감싸는 `npm start`와 `npm run update` 스크립트를 실행합니다.
- 서버에서 **비어 있는 포트 80, 443, 4317**. 아래 표에 OneUptime이 호스트에서 사용하는 모든 포트가 나와 있습니다.

| 호스트 포트 | 사용하는 곳 | 설정 | 용도 |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | 대시보드, API, 텔레메트리 수집, Let's Encrypt 검증. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | OneUptime이 인증서를 관리할 때 인스턴스의 HTTPS, 그리고 사용자 지정 도메인의 상태 페이지와 대시보드. |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OpenTelemetry 익스포터와 자체 프록시에서 오는, TLS 없는 gRPC를 통한 OTLP. 닫으려면 설정을 비워 두세요. [gRPC로 OTLP 보내기](#grpc로-otlp-보내기)를 참고하세요. |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | `npm run backup`과 `restore.sh`가 서버 자체에서 PostgreSQL에 접근하게 합니다. `127.0.0.1`에만 게시됩니다. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | 프로브 자체의 서버. 서버 바깥에서는 필요하지 않습니다. |
| 4100 | `browser-runner` | `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` | `probe-1`이 합성 검사를 넘겨주는 곳으로, `127.0.0.1`에서만 열립니다. 다른 프로그램이 이 포트를 쓰고 있으면 `npm start`가 그렇게 알려 줍니다. 그럴 때는 비어 있는 포트로 설정하세요. |
| 5140(UDP 및 TCP) | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | 네트워크 디바이스에서 오는 syslog. [네트워크 이벤트](/docs/monitor/network-events)를 참고하세요. |
| 2055, 4739, 6343(UDP) | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | 네트워크 디바이스에서 오는 NetFlow, IPFIX, sFlow. [네트워크 트래픽](/docs/monitor/network-traffic)을 참고하세요. |
| 162(UDP) | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | SNMP 트랩. 서버의 다른 프로그램이 이 포트를 쓰고 있으면 `1162`처럼 1024보다 큰 포트를 설정하고 디바이스의 트랩을 그곳으로 보내세요. [네트워크 디바이스 모니터](/docs/monitor/network-device-monitor)를 참고하세요. |

`probe-1`은 호스트의 네트워크를 사용하므로 서버의 모든 주소에서 syslog, 플로 레코드, SNMP 트랩을 수신합니다. 방화벽에서 네트워크 디바이스만 그 포트에 닿을 수 있게 하세요. 수신기를 닫으려면 `config.env`에서 해당 설정을 `false`로 하고 `npm start`를 실행하세요: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED`(플로 포트 세 개 모두) 또는 `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. 플로 포트를 `0`으로 설정하면 그 포트만 닫힙니다. 저사양 RAM 오버레이인 `docker-compose.low-ram.yml`은 syslog 수신기와 플로 수집기를 꺼 둡니다.

이 포트들은 비어 있지 않아도 됩니다. 다른 프로그램이 포트를 쓰고 있으면 그 수신기만 꺼진 채로 OneUptime의 나머지는 실행됩니다. 프로브의 로그에는 열 수 없었던 포트가 나오고, `npm run doctor`는 그 포트를 옮기는 설정을 알려 줍니다.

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

systemd가 있는 서버에서는 설치 프로그램이 Docker도 부팅할 때마다 시작되게 하므로(`systemctl enable docker`), 재부팅 후에도 OneUptime이 다시 올라옵니다.

프로덕션에서는 이 방법으로 OneUptime을 실행하세요. 설치 프로그램이 아래의 [전체 저장소 설치](#전체-저장소-설치)를 구성하며, `npm run update`, `npm run backup`, `npm run restore`, `npm run doctor`가 그 운영을 맡습니다. [독립 실행 빠른 시작](#독립-실행-빠른-시작-클론-없음-nodejs-없음)은 OneUptime을 체험해 보기 위한 것입니다.

### 독립 실행 빠른 시작 (클론 없음, Node.js 없음)

빠른 시작은 파일 하나로 OneUptime을 실행하며, 체험용입니다. 의지할 서버에는 위의 설치 프로그램을 사용하세요. 빠른 시작에는 전체 설치의 도구가 하나도 없습니다:

- `npm run update`: 새 설정을 추가하고, 변경된 기본값을 적용하며, 업데이트가 메이저 버전을 건너뛰기 전에 멈춥니다. 대신 [빠른 시작 업데이트](#빠른-시작-업데이트)에서 파일을 다시 내려받습니다.
- `npm run backup`과 `npm run restore`, 그리고 Admin Dashboard의 서버 설정이 그 백업에 대해 보여 주는 내용: 대신 [빠른 시작 백업](#빠른-시작-백업)에서 직접 합니다.
- `npm run doctor`, 그리고 `npm start`가 OneUptime을 시작하기 전후에 하는 점검.
- 서버에 맞춘 메모리 한도: 메모리가 16 GB 미만이면 파일 머리글에 나온 대로 `.env`에 직접 설정하세요.
- low-RAM 및 scale 오버레이.
- 전체 설치가 여는 포트 4317의 gRPC를 통한 OTLP: 빠른 시작은 파일 머리글에 나온 대로 `.env`에 `ONEUPTIME_OTLP_GRPC_PORT`가 설정되어 있을 때만 이 포트를 엽니다.

Compose v2 플러그인이 포함된 Docker가 이미 설치되어 있고 저장소를 클론하거나 호스트에 Node.js를 설치하지 않고 OneUptime을 시작하려는 경우, 독립형 `compose.quickstart.yml` 파일을 프로브의 seccomp 프로필과 함께 내려받아 그 폴더에서 실행하세요.

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

첫 실행 시 `init-secrets`가 무작위 256비트 시크릿을 영구 Docker 볼륨에 생성해 재시작 시 자동으로 재사용되며, ClickHouse 설정도 Compose 파일 안에 직접 포함되어 있습니다. `browser-runner` 서비스는 합성 모니터의 브라우저를 전체 설치와 같이 잠근 상태로 실행하며, 그 seccomp 프로필은 `compose.quickstart.seccomp.json`에 있습니다. 이 파일을 같은 폴더에 두세요. 없으면 시작은 아무것도 바꾸기 전에 멈춥니다.

사용자 지정 `HOST`, HTTPS, 포트, 이메일 또는 직접 만든 시크릿을 사용하려면 `compose.quickstart.yml` 옆에 표준 `.env` 파일을 두고 `docker compose -f compose.quickstart.yml up -d`를 다시 실행하세요. [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env)에 있는 앱, 인그레스, 프로브, Runner의 설정은 모두 그곳에서 작동하며, 기본값도 전체 설치와 같습니다. `$`나 `#`가 들어간 값은 `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`처럼 작은따옴표로 감싸세요. 감싸지 않으면 Compose는 `$`를 변수의 시작으로, `#`를 주석의 시작으로 읽습니다.

그런 다음 앱이 올라오면 로그에 기록하는 가입 링크로 관리자 계정을 만드세요. 서버의 설정 토큰이 담긴 그 링크만 첫 계정을 만들 수 있습니다. 다음 명령으로 링크를 찾으세요:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

무언가 동작하지 않으면 `compose.quickstart.yml` 옆에서 빠른 시작의 doctor를 실행하세요. OneUptime 자체 이미지로, 빠른 시작의 네트워크에서 실행되므로 저장소도 Node.js도 필요 없습니다:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

PostgreSQL과 ClickHouse(`.env`에 Valkey가 지정되어 있으면 Valkey도)가 응답하는지와 앱이 준비되었는지 확인하고, `npm run doctor`처럼 OneUptime이 스스로 보는 것을 물어본 다음, 잘못된 것을 가장 심각한 것부터 각각의 해결 방법과 함께 나열하고, 이어서 어떤 제품이 꺼져 있는지처럼 문제는 아니지만 알아 둘 만한 것을 • 표시와 함께 나열합니다. ✗ 표시된 항목을 고쳐야 하면 `1`로 종료하며, `npm run doctor`처럼 `--json`과 `--quiet`를 받습니다. 컨테이너 자체는 보지 못하므로 `docker compose -f compose.quickstart.yml ps`로 확인하라고 알려 주는데, 그 실행에 Docker 소켓을 읽기 전용으로 넘겨주면 컨테이너도 확인합니다:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

:::details Unraid에서 Compose Manager로 독립 실행 빠른 시작 실행하기
Unraid의 Apps 탭에서 Compose Manager(또는 Compose Manager Plus)를 설치한 뒤, PostgreSQL, ClickHouse 및 생성된 시크릿이 `docker.img` 밖에 저장되도록 SSD 또는 캐시 기반 `appdata` 공유에 영구 폴더를 만듭니다.

```bash
mkdir -p /mnt/user/appdata/oneuptime/{postgres,clickhouse,server-secrets,agent-secrets}
```

Unraid에서 Docker를 열고 Add Stack을 클릭한 다음 스택 이름을 `oneuptime`으로 지정합니다. Compose 탭에 `https://oneuptime.com/compose.quickstart.yml`을 붙여 넣고 맨 아래 `volumes:` 블록을 다음 블록으로 교체합니다. 데이터와 시크릿은 위에서 만든 폴더에 저장되고, 나머지 볼륨은 `docker.img`에 그대로 있습니다.

```yaml title="compose.quickstart.yml"
volumes:
  postgres:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/postgres
  clickhouse:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/clickhouse
  server-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/server-secrets
  agent-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/agent-secrets
  runner-secrets:
  postgres-secrets:
  clickhouse-secrets:
  valkey-secrets:
  ingress-secrets:
  valkey:
  clamav:
  browser-runner-key:
  telemetry-wal:
```

스택에는 Compose 파일 옆에 프로브 브라우저의 보안 프로필인 `compose.quickstart.seccomp.json`도 필요합니다. 이 파일이 없으면 아무것도 시작되지 않습니다. Unraid 터미널에서 스택 폴더로 다운로드합니다(이름이 `oneuptime`인 스택의 폴더입니다. 다른 이름이나 폴더를 선택했다면 그 폴더를 사용하세요).

```bash
curl -fsSL https://oneuptime.com/compose.quickstart.seccomp.json -o /boot/config/plugins/compose.manager/projects/oneuptime/compose.quickstart.seccomp.json
```

Unraid WebGUI가 포트 80과 443을 사용하므로 ENV 탭에서 OneUptime을 다른 포트로 옮기고 `HOST`에 Unraid 주소와 포트를 설정합니다(리버스 프록시 뒤에 두는 경우 `HOST=oneuptime.example.com`, `HTTP_PROTOCOL=https`, `PROVISION_SSL=false`, `TRUSTED_PROXY_HOPS=2`를 설정합니다).

```ini title=".env"
HOST=192.168.1.50:8080
HTTP_PROTOCOL=http
ONEUPTIME_HTTP_PORT=8080
STATUS_PAGE_HTTPS_PORT=8443
```

`compose.quickstart.yml`에서는 `probe-1`이 내부 `oneuptime` 브리지 네트워크로 `ingress`에 연결되므로 호스트 포트를 바꿔도 기본 프로브 연결이 끊어지지 않습니다. Compose Up을 클릭하고 `http://192.168.1.50:8080`을 엽니다.
:::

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

`config.env`에는 설치의 모든 비밀번호와 키가 담깁니다. `npm start`는 그 값을 쓰기 전에 이 파일을 여러분만 읽고 쓸 수 있게 만들고(모드 `600`), 서버의 다른 사용자가 읽을 수 있는 `config.env`에 대해서는 경고합니다. [시크릿 저장소에 비밀 값 보관하기](/docs/self-hosted/hardening#시크릿-저장소에-비밀-값-보관하기)를 참고하세요.

`config.example.env`에는 대부분의 설치에서 바꾸는 설정이 나와 있습니다. OneUptime 서버가 읽는 그 밖의 모든 설정도 `config.env`에서 동작합니다. 예를 들어 로그인 속도 제한은 `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50`으로 정합니다. `npm start`가 이 값을 OneUptime에 전달하며, 설정하지 않은 설정은 기본값을 유지합니다.

[설정 참조](/docs/self-hosted/settings-reference)에는 모든 설정이 기본값, 그리고 그 설정을 정하는 Helm 차트의 값과 함께 나와 있습니다.

`npm start`는 `config.env`에 OneUptime의 어느 부분도 읽지 않는 이름이 있으면 경고하고, 의도했을 법한 설정의 이름을 알려 줍니다:

```text
  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?
```

경고일 뿐이며 OneUptime은 시작됩니다. `npm run doctor`도 같은 내용을 해결 방법과 함께 알려 줍니다. Docker Compose가 시작하는 프로브와 Runner는 각자의 `GLOBAL_PROBE_1_...`, `GLOBAL_PROBE_2_...`, `GLOBAL_RUNNER_...` 설정을 받습니다. 그중 하나에 다른 설정을 주려면 `docker-compose.override.yml`에서 그 서비스의 `environment`에 추가하세요.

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

그냥 `docker compose`는 `config.env`가 아니라 `.env`를 읽습니다. `WithConfig.sh` 없이 실행하려면 `.env`를 `config.env`에 한 번 링크하세요: `ln -s config.env .env`. 그래도 저사양 RAM 오버레이(`ONEUPTIME_COMPOSE_OVERLAY=low-ram`)는 추가되지 않으며, 셸이 내보낸 변수가 `.env`의 변수보다 우선합니다. 둘 중 하나라도 필요하다면 `npm start`나 `sh Scripts/Install/WithConfig.sh docker compose ...`를 사용하세요.
:::

`npm start`는 먼저 서버를 확인합니다. Docker, 메모리, 디스크 공간, OneUptime이 쓰는 포트, 그리고 `HOST`입니다. OneUptime이 동작하지 못하게 할 문제가 있으면 멈추고 무엇을 바꿔야 하는지 알려 줍니다. 그다음 `config.env`의 자리 표시자 비밀 값마다 고유한 임의 값을 넣고, OneUptime을 시작한 뒤 모든 부분이 응답할 때까지 기다립니다. 첫 시작에는 몇 분이 걸립니다. Docker가 이미지를 내려받고 OneUptime이 데이터베이스를 만들기 때문입니다. 마지막에 열 주소와 함께 다음을 출력합니다: **OneUptime is up!**

### 첫 계정 만들기

`npm start`가 **OneUptime is up!** 다음에 출력하는 가입 링크(예: `http://localhost/accounts/register?setup=...`)를 열고 가입하세요. 새 인스턴스의 첫 계정은 마스터 관리자가 되며, `/admin`에서 Admin Dashboard를 열 수 있습니다. 서버의 설정 토큰, 곧 `config.env`의 `ONEUPTIME_SETUP_TOKEN`이 담긴 링크만 그 계정을 만들 수 있습니다. 토큰이 없는 가입은 거부되므로, 여러분의 서버를 먼저 발견한 누군가가 스스로 관리자가 될 수 없습니다. `npm run status-check`는 링크를 다시 출력합니다. 서버에 계정이 생긴 뒤에는 토큰이 쓰이지 않습니다.

브라우저 없이 계정을 만들려면 처음 시작하기 전에 `config.env`에 `ONEUPTIME_FIRST_ADMIN_EMAIL`과 `ONEUPTIME_FIRST_ADMIN_PASSWORD`(15~100자)를 설정하세요. OneUptime이 시작하면서 계정을 만들며, 그 뒤에는 `config.env`에서 비밀번호를 지워도 됩니다. `https://oneuptime.com/install.sh`의 설치 프로그램이 이 값들을 묻습니다.

페이지에 접근할 수 있는 사람은 누구나 여러분 다음에 가입할 수 있습니다. 이를 막으려면 Admin Dashboard를 열고 **설정 > 인증**으로 가서 **가입 허용**을 끄세요. 프로젝트에 초대한 사람은 여전히 계정을 만들 수 있습니다. 처음 시작할 때부터 가입을 꺼 두려면 그 전에 `config.env`에 `DISABLE_SIGNUP=true`를 설정하세요. OneUptime은 서버가 새것일 때 이 값을 한 번 읽으며, 그 뒤로는 스위치가 결정합니다.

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
| `ONEUPTIME_SETUP_TOKEN` | 새 서버의 첫 계정, 곧 관리자 계정을 만드는 일. 이 값이 담긴 가입 링크만 그 계정을 만들 수 있습니다. 서버에 계정이 생긴 뒤에는 쓰이지 않습니다. |

> [!IMPORTANT]
> OneUptime이 시작된 뒤에는 비밀 값을 그대로 두세요. PostgreSQL은 데이터베이스를 만들 때만 비밀번호를 받으며, 나중에 `ENCRYPTION_SECRET`만 바꾸면 이전 값으로 암호화된 모든 값을 읽을 수 없게 됩니다. 대신 `npm run rotate-encryption-secret`으로 교체하세요. 저장된 모든 값을 새 키로 다시 암호화합니다. 그래서 `npm start`는 PostgreSQL이 데이터베이스를 만들기 전인 새 설치에서만 `DATABASE_PASSWORD`와 `ENCRYPTION_SECRET`을 설정합니다.

Docker CLI를 쓴다면 처음 시작하기 전에 `config.env`를 여러분만 읽고 쓸 수 있게 만들고 자리 표시자를 직접 바꾸세요:

```bash
chmod 600 config.env
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

마지막 명령은 `0`을 출력합니다. 남은 자리 표시자가 없다는 뜻입니다. 이 반복문은 모든 Linux 서버에 있는 GNU `sed`를 사용하며, 이 도구는 파일의 모드를 그대로 유지합니다.

## HTTPS 설정

OneUptime은 HTTPS를 추가하는 세 가지 방법 중 하나를 고를 때까지 일반 HTTP로 서비스합니다:

| | OneUptime이 인증서를 받게 하기 | 직접 준비한 인증서 사용 | 직접 운영하는 리버스 프록시 사용 |
| --- | --- | --- | --- |
| **TLS 종료 위치** | OneUptime의 `ingress`, 스스로 갱신하는 무료 Let's Encrypt 인증서 사용 | OneUptime의 `ingress`, 직접 주는 인증서 사용: 자체 인증 기관에서 발급한 인증서, 와일드카드 인증서 또는 구입한 인증서 | 프록시: Caddy, Nginx 또는 로드 밸런서 |
| **필요한 것** | 서버를 가리키는 공개 도메인 이름, 인터넷에서 접근할 수 있는 포트 80과 443 | 도메인의 인증서와 그 개인 키 | 프록시, 그리고 도메인의 인증서 |
| **설정** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **사용자 정의 도메인의 상태 페이지** | 추가 설정 없이 작동 | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`로 무료 인증서를 받거나, 도메인마다 인증서를 업로드 | 프록시가 그 도메인들도 제공해야 함: [직접 운영하는 프록시 뒤의 사용자 정의 도메인](#직접-운영하는-프록시-뒤의-사용자-정의-도메인) 참고 |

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

`HOST`는 도메인 이름이어야 합니다. OneUptime은 IP 주소나 `localhost`에 대한 인증서는 받을 수 없습니다. `LETS_ENCRYPT_ACCOUNT_KEY`를 비워 두면 OneUptime이 Let's Encrypt 계정 키를 직접 만들어 `ENCRYPTION_SECRET`으로 암호화한 뒤 데이터베이스에 보관하므로, 데이터베이스 백업에도 키가 함께 남습니다. `npm start`는 `config.env`에 키를 쓰지 않습니다. `LETS_ENCRYPT_NOTIFICATION_EMAIL`로 Let's Encrypt 갱신 알림이 발송됩니다.

#### 새 설정으로 다시 시작

```bash
npm start
```

#### HTTPS로 인스턴스 열기

`https://oneuptime.example.com`을 엽니다. OneUptime은 시작할 때 인증서를 주문하고, 그 뒤로 매시간 확인하며 남은 기간이 30일 미만이 되면 갱신합니다. 첫 인증서가 도착하기 전까지(보통 몇 분 안에) ingress는 임시 자체 서명 인증서를 제공하고 브라우저가 경고를 표시합니다.
:::

### 다른 ACME 서버에서, 또는 DNS로 인증서 주문하기

OneUptime은 `HOST`의 인증서와 사용자 정의 도메인의 인증서를 Let's Encrypt에서 주문하며, Let's Encrypt는 인터넷에서 각 이름의 포트 80에 연결해 이름을 확인합니다. `config.env`의 설정으로 이를 바꿀 수 있습니다:

- **다른 ACME 서버.** `ACME_DIRECTORY_URL`은 인터넷에 연결되지 않은 서버도 닿을 수 있는, step-ca, HashiCorp Vault, Active Directory Certificate Services처럼 ACME를 지원하는 자체 인증 기관에서 인증서를 주문합니다. 또는 ZeroSSL이나 Sectigo처럼 외부 계정 바인딩을 요구하는 공개 인증 기관에서 주문합니다.
- **DNS로 `HOST`의 이름 증명(DNS-01).** `ACME_DNS_PROVIDER`는 TXT 레코드 `_acme-challenge.<HOST>`로 `HOST`의 이름을 증명합니다. OneUptime은 확인 전에 DNS 공급자의 API로 이 레코드를 추가하고 확인 후에 제거하므로, 포트 80을 인터넷에 닫아 둘 수 있습니다. Cloudflare와 Amazon Route 53에서 작동합니다. 사용자 정의 도메인은 그 소유자의 이름이고 OneUptime이 쓸 수 없는 영역에 있으므로, 여전히 포트 80에서 확인합니다.

[OneUptime이 인증서를 받게 하기](#oneuptime이-인증서를-받게-하기)의 설정과 함께 설정하고 `npm start`로 다시 시작하세요. 이 설정이 생기기 전의 `config.env`에는 해당 줄이 없으며, `npm run update`가 추가합니다.

#### 자체 ACME 서버

예를 들어 인터넷이 닿지 않는 네트워크의 step-ca라면:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime은 HTTPS로 ACME 서버에 연결하므로 그 서버의 인증서를 신뢰해야 합니다. `TRUSTED_CA_CERTIFICATES_FILE`이 가리키는 파일에 인증 기관의 루트 인증서를 넣으세요([자체 인증 기관 신뢰하기](#자체-인증-기관-신뢰하기) 참고). 그렇지 않으면 주문이 실패하고 그렇다고 알려 줍니다. 그다음 ACME 서버는 서버의 포트 80에서, 또는 `ACME_DNS_PROVIDER`가 있으면 DNS로 `HOST`의 이름을 확인합니다. 브라우저는 실행되는 기기가 자체 인증 기관을 신뢰하면 그 인증서를 신뢰하며, `npm run doctor`도 그 파일로 인증서를 확인합니다.

외부 계정 바인딩을 요구하는 ACME 서버라면 그 서버가 보여 주는 키 ID와 HMAC 키를 설정하세요. 다음은 ZeroSSL의 예입니다:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime은 Let's Encrypt에서 주문할 때만 Let's Encrypt의 속도 제한을 넘지 않도록 주문 간격을 둡니다. step-ca의 인증서처럼(바꾸지 않으면 24시간) 수명이 90일보다 짧은 인증서도 90일짜리 인증서와 같은 수명 비율에서 갱신되고, **OneUptime 상태**와 `npm run doctor`의 경고를 받습니다. `HOST`의 인증서는 수명의 마지막 3분의 1에 갱신되므로, 24시간짜리 인증서는 만료 8시간 전에 갱신됩니다.

#### DNS로 HOST의 이름 증명하기

Cloudflare에서는 **My Profile > API Tokens**에서 `HOST`가 있는 영역에 대한 **Zone > Zone > Read** 권한과 **Zone > DNS > Edit** 권한을 가진 API 토큰을 만드세요:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

Amazon Route 53에서는 IAM 사용자의 액세스 키를 주세요:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

EC2 인스턴스에서는 액세스 키를 비워 두면 대신 인스턴스 프로필의 역할을 사용합니다. 이때 컨테이너가 메타데이터에 닿도록 인스턴스의 메타데이터 홉 제한을 2로 설정하세요. IAM 사용자나 역할에는 다음 권한이 필요합니다:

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

OneUptime은 Route 53이 모든 네임 서버에서 레코드를 제공할 때까지 기다린 다음 ACME 서버가 확인하게 합니다. 주문이 실패하면 Admin Dashboard의 **OneUptime 상태**가 DNS 공급자의 응답대로 그 이유를 알려 줍니다. 받아들여지지 않는 토큰이나 키, 빠진 권한, `HOST`가 들어 있는 영역이 없는 경우 등입니다. 주문 후 OneUptime이 제거하지 못한 레코드는 해가 없습니다. 로그에 그 레코드가 나오며, 직접 제거할 수 있습니다.

### 직접 준비한 인증서 사용

OneUptime의 ingress가 이미 가진 인증서로 `HOST`를 HTTPS로 제공합니다. 자체 인증 기관에서 발급한 인증서, 와일드카드 인증서, 구입한 인증서 모두 됩니다. 앞에 프록시를 두지 않으며, Let's Encrypt에서 아무것도 주문하지 않습니다.

:::steps
#### certs 폴더에 인증서 넣기

인증서와 그 뒤에 이어지는 체인, 그리고 개인 키를 OneUptime 폴더의 `certs` 폴더에 복사하고, 키는 소유자만 읽을 수 있게 하세요:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

두 파일 모두 PEM 형식입니다. 인증서 파일은 `-----BEGIN CERTIFICATE-----`로 시작하며, `fullchain.pem`처럼 도메인의 인증서가 먼저 오고 그다음 그 인증서를 발급한 기관들의 인증서가 옵니다. 키 파일은 `-----BEGIN PRIVATE KEY-----`나 그와 비슷한 줄로 시작하며, ingress가 입력할 수 없으므로 암호가 없어야 합니다. `openssl pkey -in key.pem -out key-without-passphrase.pem`은 암호 없이 키를 씁니다. `.pfx`나 `.p12` 파일에서는 `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt`와 `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`로 두 파일을 얻습니다. Git은 `certs` 폴더에 있는 파일을 건드리지 않습니다.

#### config.env에 인증서 파일 지정하기

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

인증서는 `HOST`, 즉 그 이름이나 `*.example.com` 같은 와일드카드를 포함해야 합니다. 두 경로 모두 `./certs/`로 시작합니다. Docker Compose는 그 폴더를 읽기 전용으로 ingress에 마운트하며, 이 서버의 다른 폴더는 마운트하지 않습니다. 이 설정이 생기기 전의 `config.env`에는 해당 줄이 없으며, `npm run update`가 추가합니다.

#### 새 인증서 설정으로 다시 시작

```bash
npm start
```

`npm start`는 ingress처럼 먼저 파일을 확인합니다. 파일이 없거나, 키가 인증서의 키가 아니거나, 인증서가 `HOST`를 포함하지 않거나, 만료되었거나, 체인보다 뒤에 있거나, `PROVISION_SSL=true` 때문에 `HOST`용 인증서를 따로 주문하게 되면 멈춥니다. 무엇을 바꿀지 알려 주고, 잘못된 것이 없으면 `HOST`를 어떤 인증서로 제공하는지 알려 줍니다. `npm run doctor`도 같은 내용을 알려 줍니다.

#### 인스턴스를 열어 인증서 확인하기

`https://oneuptime.example.com`을 여세요. 브라우저에 직접 준비한 인증서가 표시됩니다.
:::

인증서를 갱신하려면 새 파일을 같은 이름으로 이전 파일 위에 복사하세요. ingress는 1분마다 파일을 다시 읽어, 다시 시작하지 않고도 1~2분 안에 새 인증서를 제공합니다. 확인을 통과한 쌍만 제공하므로, 예를 들어 갱신한 인증서를 이전 키와 함께 두면 제공하지 않습니다. 이때 ingress는 가지고 있던 인증서를 계속 쓰고, 그 이유를 로그(`docker compose logs ingress`)에 남깁니다.

Admin Dashboard의 **OneUptime 상태**는 `HOST`를 제공하는 인증서가 만료되기 14일 전에 경고하고, 서버 관리자에게 이메일을 보냅니다. ingress가 직접 준비한 인증서를 한 번도 제공하지 못해 대신 임시 인증서를 제공할 때도 그렇다고 알리고, 어디를 봐야 하는지 알려 줍니다.

[독립 실행 빠른 시작](#독립-실행-빠른-시작-클론-없음-nodejs-없음)도 같은 방식으로 `compose.quickstart.yml` 옆의 `certs` 폴더를 ingress에 마운트합니다. 파일을 그곳에 복사하고, 같은 줄을 빠른 시작의 `.env`에 넣은 다음 `docker compose -f compose.quickstart.yml up -d`를 실행하세요. 폴더가 없으면 빠른 시작이 시작될 때 Docker가 만들며, Linux에서는 소유자가 root가 됩니다. `sudo` 없이 파일을 복사하려면 먼저 `mkdir certs`로 직접 만드세요. 빠른 시작에는 파일을 확인하는 `npm start`가 없습니다. ingress가 파일을 제공하지 않으면 `docker compose -f compose.quickstart.yml logs ingress`가 그 이유를 알려 줍니다.

### 직접 운영하는 리버스 프록시 사용

이 단계에서는 OneUptime과 같은 서버에서 프록시를 실행합니다. 프록시가 다른 머신에서 실행된다면 첫 단계를 건너뛰고, 프록시가 이 서버의 포트 80을 가리키게 한 뒤, 클라우드 제공업체의 방화벽으로 포트 80과 443에는 프록시만 닿게 하세요. 프록시를 거치지 않고 OneUptime에 닿는 방문자는 OneUptime이 자신을 세는 주소를 직접 고를 수 있습니다.

:::steps
#### ingress를 포트 80과 443에서 옮기기

프록시에 포트 80과 443이 필요하므로 ingress를 다른 포트로 옮기고, 이 서버의 루프백 주소 `127.0.0.1`에서만 공개해 방문자가 프록시를 통해서만 OneUptime에 닿게 합니다.

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

마지막 줄은 gRPC를 통한 OTLP의 포트도 [프록시가 닿을 수 있는](#자체-프록시를-통해) 루프백 주소에만 둡니다.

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

`config.env`에는 위 단계의 설정이 그대로 있습니다: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false`, 그리고 Caddy와 ingress를 세는 `TRUSTED_PROXY_HOPS=2`. 그러면 `npm run doctor -- --all`이 `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`라고 알려 줍니다.
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    listen [::]:80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl http2;
    listen [::]:443 ssl http2;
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

    # OpenTelemetry over gRPC.
    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
    }
}
```
인증서 경로는 Certbot이 Let's Encrypt 인증서를 두는 위치입니다. 인증서를 다른 곳에서 받았다면 그 경로를 사용하세요. `sudo nginx -t && sudo systemctl reload nginx`로 파일을 확인하고 Nginx를 다시 불러옵니다.

Red Hat Enterprise Linux, 이를 기반으로 한 Rocky Linux와 AlmaLinux 같은 시스템, 그리고 Fedora에서는 SELinux가 Nginx의 OneUptime 연결을 막습니다. `sudo setsebool -P httpd_can_network_connect on`을 실행할 때까지 방문자는 **502 Bad Gateway**를 받습니다.

`config.env`에는 위 단계의 설정이 그대로 있습니다: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false`, 그리고 Nginx와 ingress를 세는 `TRUSTED_PROXY_HOPS=2`. 그러면 `npm run doctor -- --all`이 `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`라고 알려 줍니다.
@tab Traefik
Traefik을 이 서버에서 서비스로, 또는 `network_mode: host`인 컨테이너로 실행해 `127.0.0.1:8080`에 닿게 하세요. 정적 구성에는 엔트리 포인트, 인증서 리졸버, 더 긴 읽기 제한 시간을 지정하고, 동적 구성 파일은 `HOST`를 OneUptime으로 보냅니다:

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
Traefik은 인증서를 직접 받아 갱신하고, 호스트 이름을 전달하며, 방문자가 보낸 값 대신 `X-Forwarded-Proto`와 `X-Forwarded-For`를 설정하고, WebSocket 연결과 MCP 스트림을 통과시킵니다. Traefik 3부터는 긴 업로드처럼 60초 안에 다 읽지 못한 요청을 끝내므로, `readTimeout`으로 OneUptime 자체 ingress와 같은 300초를 줍니다. 요청 본문 크기는 제한하지 않으며, OneUptime의 ingress가 50 MB가 넘는 본문을 거부합니다. 정적 구성을 바꾼 뒤에는 Traefik을 다시 시작하세요. 동적 파일은 스스로 다시 읽습니다.

OneUptime의 ingress에 붙인 Docker 레이블이 동적 파일을 대신할 수도 있습니다. 그러려면 정적 구성에서 `file` 대신 Docker를 프로바이더로 지정하고, Traefik을 컨테이너로 실행한다면 `/var/run/docker.sock`을 마운트하세요:

```yaml title="/etc/traefik/traefik.yml"
providers:
  docker:
    exposedByDefault: false
```

`docker-compose.override.yml`을 `docker-compose.yml` 옆에 만들거나, 이미 있는 파일에 다음을 추가하세요. `npm start`와 `npm run update`가 이 파일을 읽습니다.

```yaml title="docker-compose.override.yml"
services:
  ingress:
    labels:
      - traefik.enable=true
      - traefik.http.routers.oneuptime.rule=Host(`oneuptime.example.com`)
      - traefik.http.routers.oneuptime.entrypoints=websecure
      - traefik.http.routers.oneuptime.tls.certresolver=letsencrypt
      - traefik.http.services.oneuptime.loadbalancer.server.port=7849
```

그런 다음 `npm start`를 실행하세요. 엔트리 포인트, 인증서 리졸버, 읽기 제한 시간은 레이블로 설정할 수 없으므로 정적 구성에 남습니다. `7849`는 ingress가 컨테이너 안에서 HTTP를 받는 포트입니다.

Traefik 앞에 Cloudflare의 프록시도 있다면 엔트리 포인트의 `forwardedHeaders.trustedIPs`에 Cloudflare의 주소를 나열해 Traefik이 Cloudflare가 보내는 방문자 주소를 유지하게 하고, `TRUSTED_PROXY_HOPS=3`(Cloudflare, Traefik, ingress)을 설정하세요.

`config.env`에는 위 단계의 설정이 그대로 있습니다: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false`, 그리고 Traefik과 ingress를 세는 `TRUSTED_PROXY_HOPS=2`. 그러면 `npm run doctor -- --all`이 `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`라고 알려 줍니다.
@tab HAProxy
HAProxy는 인증서와 그 뒤의 체인, 그리고 키를 한 파일에서 읽습니다: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. `/etc/haproxy/haproxy.cfg`의 `global` 섹션은 그대로 두고, 나머지 대신 그 뒤에 다음 섹션을 넣으세요:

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
    bind :::80 v4v6
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :::443 v4v6 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
`:::443 v4v6`은 IPv6와 IPv4로 오는 방문자를 모두 받습니다. HAProxy는 브라우저가 보낸 그대로 호스트 이름을 전달하고, `option forwardfor`는 방문자의 주소를 `X-Forwarded-For`에 추가하며, `timeout tunnel`은 조용한 동안에도 WebSocket 연결을 열어 둡니다. 요청 본문 크기는 제한하지 않으며, OneUptime의 ingress가 50 MB가 넘는 본문을 거부합니다. `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`로 파일을 확인하고 HAProxy를 다시 불러오세요.

`config.env`에는 위 단계의 설정이 그대로 있습니다: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false`, 그리고 HAProxy와 ingress를 세는 `TRUSTED_PROXY_HOPS=2`. 그러면 `npm run doctor -- --all`이 `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`라고 알려 줍니다.
@tab Apache
Debian과 Ubuntu에서는 사이트에 필요한 모듈을 켜세요:

```bash
sudo a2enmod ssl http2 proxy proxy_http headers
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com
    Protocols h2 http/1.1

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # Some page addresses hold a name with a slash in it, such as qemu%2F100.
    AllowEncodedSlashes NoDecode

    # Everything goes to OneUptime, WebSocket connections included.
    ProxyPass        / http://127.0.0.1:8080/ nocanon upgrade=websocket
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache는 방문자의 주소를 스스로 `X-Forwarded-For`에 추가합니다. `upgrade=websocket`에는 Apache 2.4.47 이상이 필요합니다. 인증서 경로는 Certbot이 Let's Encrypt 인증서를 두는 위치입니다. 인증서를 다른 곳에서 받았다면 그 경로를 사용하세요. `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`로 사이트를 켜고 Apache를 다시 불러오세요.

Red Hat Enterprise Linux, 이를 기반으로 한 Rocky Linux와 AlmaLinux 같은 시스템, 그리고 Fedora에서는 SELinux가 Apache의 OneUptime 연결을 막습니다. `sudo setsebool -P httpd_can_network_connect on`을 실행할 때까지 방문자는 **503 Service Unavailable**를 받습니다.

`config.env`에는 위 단계의 설정이 그대로 있습니다: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false`, 그리고 Apache와 ingress를 세는 `TRUSTED_PROXY_HOPS=2`. 그러면 `npm run doctor -- --all`이 `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`라고 알려 줍니다.
@tab Cloudflare Tunnel
Cloudflare는 에지에서 TLS를 종료하고, 이 서버의 `cloudflared`가 각 요청을 ingress로 가져오므로 이 서버의 어떤 포트도 인터넷에 열 필요가 없습니다. `cloudflared tunnel create oneuptime`으로 터널을 만들면 자격 증명 파일이 생기며, `cloudflared tunnel route dns oneuptime oneuptime.example.com`으로 `HOST`가 터널을 가리키게 하세요. 그런 다음 자격 증명 파일을 `/etc/cloudflared`로 옮기고 `HOST`를 ingress로 보내세요:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
`cloudflared`를 이 서버에서 서비스로, 또는 `network_mode: host`인 컨테이너로 실행해 `localhost:8080`에 닿게 하고, 파일을 바꾼 뒤에는 다시 시작하세요. 대신 Cloudflare 대시보드에서 관리하는 터널이라면 그곳에서 `HOST`를 서비스 `http://localhost:8080`으로 라우팅하세요.

Cloudflare는 호스트 이름을 전달하고, `X-Forwarded-Proto`를 보내고, 방문자의 주소를 `X-Forwarded-For`에 추가하며, WebSocket 연결을 통과시킵니다. OneUptime이 응답하는 데 100초가 넘게 걸리면 오류 524로 요청을 끝내는데, OneUptime 자체 ingress는 300초를 기다립니다. Free와 Pro 요금제에서는 최대 100 MB의 요청 본문을 받으며, 이는 OneUptime의 ingress가 받는 50 MB보다 큽니다.

Cloudflare는 자신이 제공하는 이름만 전달합니다. 자체 도메인에 있는 상태 페이지, 대시보드, 양식은 Cloudflare 계정의 영역으로서 각각 마지막 규칙 위에 둔 자체 규칙으로 터널에 라우팅되거나, Cloudflare for SaaS의 custom hostname으로서만 터널에 닿습니다.

`config.env`에는 위 단계의 설정이 그대로 있습니다: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false`, 그리고 Cloudflare와 ingress를 세는 `TRUSTED_PROXY_HOPS=2`. `cloudflared`는 `X-Forwarded-For`에 주소를 추가하지 않기 때문입니다. 그러면 `npm run doctor -- --all`이 `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`라고 알려 줍니다.
@tab AWS ALB
Application Load Balancer는 AWS Certificate Manager의 인증서로 TLS를 종료하고, 각 요청을 이 서버의 포트 80으로 전달합니다. 다른 머신에 있는 프록시가 모두 그렇듯 위의 첫 단계는 건너뛰세요. ingress는 포트 80과 443에 그대로 두고, 로드 밸런서의 보안 그룹만 그 포트에 닿을 수 있게 합니다. 로드 밸런서는 다음과 같이 설정하세요:

- 프로토콜 `HTTP`, 포트 `80`으로 이 서버를 대상으로 하고, 경로 `/status/live`에서 상태 검사를 하는 대상 그룹. OneUptime은 호스트 이름과 상관없이 이 경로에 응답합니다.
- 인증서를 사용해 대상 그룹으로 전달하는 포트 443의 `HTTPS` 리스너, 그리고 HTTPS로 리디렉션하는 포트 80의 `HTTP` 리스너.
- 로드 밸런서 속성에서 60초 대신 300초로 설정한 유휴 제한 시간. OneUptime 자체 ingress가 가장 느린 응답을 기다리는 시간과 같습니다.

로드 밸런서는 호스트 이름을 전달하고, `X-Forwarded-Proto`를 보내고, 방문자의 주소를 `X-Forwarded-For`에 추가하며, WebSocket 연결을 통과시킵니다. 요청 본문 크기는 제한하지 않으며, OneUptime의 ingress가 50 MB가 넘는 본문을 거부합니다.

`config.env`에는 OneUptime에 프록시 뒤에 있다고 알리는 단계의 설정이 그대로 있습니다: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false`, 그리고 로드 밸런서와 ingress를 세는 `TRUSTED_PROXY_HOPS=2`. 그러면 `npm run doctor -- --all`이 `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`라고 알려 줍니다.
:::

모두 방문자가 HTTPS로 왔다는 것을 OneUptime에 알려 주는 `X-Forwarded-Proto`를 보냅니다. 다른 프록시도 이 헤더를 보내야 하며, 그렇지 않으면 사용자 정의 도메인에 있는 상태 페이지와 대시보드의 로그인 쿠키가 HTTPS에만 머물지 않습니다.

#### 프록시를 통해 인스턴스 열기

`https://oneuptime.example.com`을 엽니다. 프록시의 인증서로 제공되는 OneUptime 로그인 페이지가 보여야 합니다.
:::

> [!NOTE]
> OpenTelemetry도 프록시를 거쳐 OneUptime에 도달합니다. HTTP로는 `/otlp`로, gRPC로는 [자체 프록시를 통해](#자체-프록시를-통해)에 나온 대로 도달합니다.

### 프로브, 에이전트, CLI를 방화벽에서 통과시키기

Cloudflare의 방화벽이나 AWS WAF처럼 OneUptime 앞에 있는 웹 애플리케이션 방화벽은 브라우저에서 오지 않은 요청을 돌려보낼 수 있습니다. OneUptime의 프로그램은 모든 요청의 `User-Agent` 헤더에 자기 이름을 밝히므로, 이들을 통과시키는 규칙을 작성할 수 있습니다.

| 프로그램 | `User-Agent` |
| --- | --- |
| [프로브](/docs/probe/custom-probe) | `OneUptime-Probe/19.0.0` |
| [서버](/docs/monitor/server-monitor), [Docker 호스트](/docs/telemetry/docker-host), [Kubernetes 클러스터](/docs/telemetry/kubernetes-agent)의 에이전트 | `OneUptime-Agent/19.0.0` |
| Kubernetes AI 에이전트 | `oneuptime-kubernetes-ai-agent/19.0.0` |
| 그 밖의 [인프라 AI 에이전트](/docs/ai/infrastructure-ai-agents) | `oneuptime-resource-ai-agent/19.0.0` |
| [Runners](/docs/runbooks/agents) | `OneUptime-Runner/19.0.0` |
| [CLI](/docs/cli/index) | `OneUptime-CLI/19.0.0` |
| [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) | `OneUptime-SipVoiceGateway/19.0.0` |
| `npm run doctor`, `oneuptime backup-check-in` | `OneUptime/19.0.0` |

각 이름은 슬래시까지만 비교하세요. 그 뒤의 버전은 릴리스마다 바뀝니다. 이 이름은 누구나 보낼 수 있으므로 규칙이 봇과 브라우저 검사만 건너뛰게 하세요. 각 프로그램의 키는 OneUptime이 직접 확인합니다. OpenTelemetry Collector와 SDK는 자체 이름을 보내며, 프로브가 [다른 시스템을 위해 전달하는 요청](/docs/probe/incoming-request-ingress)에는 보낸 쪽의 `User-Agent`가 그대로 남습니다.

### 직접 운영하는 프록시 뒤의 사용자 정의 도메인

자체 도메인에 있는 상태 페이지, 대시보드, 양식도 프록시를 거쳐 OneUptime에 닿으므로, 프록시는 그 도메인들을 각각 HTTPS로 제공해야 합니다. 다음 두 구성은 누군가 도메인을 추가해도 프록시를 바꿀 필요가 없으며, OneUptime이 CNAME 레코드를 확인한 도메인에만 그렇게 합니다:

| | Caddy가 인증서 주문 | HAProxy가 도메인을 OneUptime에 전달 |
| --- | --- | --- |
| **도메인의 인증서를 주문하는 쪽** | Caddy, 누군가 도메인을 처음 열 때 | OneUptime, 도메인이 확인되면 Let's Encrypt에서 |
| **HOST의 인증서** | Caddy의 인증서 | 프록시의 인증서 |
| **설정** | 위 단계의 설정 | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx는 둘 다 하지 않습니다. 인증서를 주문하지 않으며, `HOST`의 TLS를 종료하는 동안에는 다른 이름을 그대로 전달하면서 각 방문자를 OneUptime에 알릴 수 없습니다. Nginx 뒤에서는 각 도메인의 **추가 필드**에서 인증서를 업로드하거나, 대신 OneUptime 앞에 Caddy나 HAProxy를 두세요.

#### Caddy가 인증서를 주문하게 하기

Caddy는 인증서가 없는 이름의 인증서를 주문하기 전에 OneUptime에 묻습니다. `GET /status-page-api/custom-domain-allowed?domain=<name>`은 OneUptime이 CNAME 레코드를 확인한 상태 페이지, 대시보드, 양식의 도메인에는 `200`으로, 그 밖의 이름에는 `404`로 응답하므로, 아무도 자기 이름으로 Caddy가 인증서를 주문하게 할 수 없습니다. 위 단계의 Caddyfile을 다음으로 바꾸세요:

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

`sudo systemctl reload caddy` 등으로 Caddy를 다시 불러오세요. `config.env`에는 `TRUSTED_PROXY_HOPS=2`를 포함해 위 단계의 설정이 그대로 있습니다. Caddy는 방문자가 보낸 `X-Forwarded-For`를 자신이 보는 주소로 바꿉니다.

새로 확인된 도메인의 첫 방문은 Caddy가 인증서를 주문하는 동안 몇 초 기다립니다. OneUptime은 각 응답을 1분 동안 보관하므로, 마지막 1분 안에 확인된 도메인은 그 1분이 지날 때까지 `404`로 응답할 수 있습니다. Caddy는 브라우저가 보낸 그대로 각 이름을 전달하므로, OneUptime은 그 도메인의 상태 페이지, 대시보드 또는 양식을 제공합니다.

#### HAProxy로 도메인을 OneUptime에 전달하기

여기서는 HAProxy가 자체 인증서로 `HOST`의 TLS를 종료하고, 다른 모든 이름은 그대로 OneUptime의 ingress에 전달합니다. ingress는 앞에 프록시가 없을 때처럼 각 도메인의 인증서를 Let's Encrypt에서 주문해 제공합니다. 그대로 전달된 연결에는 프록시가 방문자를 추가할 `X-Forwarded-For`가 없으므로, HAProxy는 `HOST`의 연결을 포함해 ingress로 여는 모든 연결에서 대신 PROXY 프로토콜로 각 방문자를 알립니다. 그러면 ingress가 OneUptime이 세는 유일한 `X-Forwarded-For` 항목을 추가하므로, `TRUSTED_PROXY_HOPS`는 `1`로 돌아갑니다.

ingress는 HAProxy의 연결이 OneUptime Docker 네트워크의 게이트웨이에서 오는 것으로 봅니다. 그 주소를 출력하세요:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

그 주소를 `172.18.0.1` 대신 `config.env`에 위 단계의 설정과 함께 넣으세요:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy는 `HOST`의 인증서와 그 뒤의 체인, 그리고 키를 한 파일에서 읽습니다: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :::80 v4v6
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :::443 v4v6
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host abns@oneuptime_host send-proxy-v2

frontend oneuptime_host
    bind abns@oneuptime_host accept-proxy ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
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

`haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`로 파일을 확인하고 HAProxy를 다시 불러온 다음 `npm start`를 실행하세요. 이제 ingress는 포트 8080과 8443에서 PROXY 프로토콜로 시작하는 연결만 받으며, `npm start`, `npm run doctor`, 함께 제공되는 프로브는 대신 `127.0.0.1:7848`로 ingress에 닿습니다([PROXY 프로토콜을 보내는 로드 밸런서 뒤에서](#proxy-프로토콜을-보내는-로드-밸런서-뒤에서) 참고).

그러면 `npm run doctor -- --all`이 `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`라고 알려 줍니다. 사용자 정의 도메인은 확인되고 15분 안에 자체 Let's Encrypt 인증서로 제공되며, 그 도메인의 상태 열에 그 시점이 나옵니다.

## gRPC로 OTLP 보내기

ingress는 OpenTelemetry 기본값인 서버의 포트 4317에서 TLS 없는 gRPC를 통한 OTLP를 받으며, 이 포트는 `config.env`의 `ONEUPTIME_OTLP_GRPC_PORT`가 게시합니다. 익스포터가 TLS를 끈 채 `oneuptime.example.com:4317`을 가리키게 하고, 수집 키를 `x-oneuptime-token` 헤더에 담아 보내세요. OpenTelemetry Collector에서는 다음과 같습니다:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

TLS가 없으면 익스포터와 OneUptime 사이 네트워크의 누구나 수집 키와 텔레메트리를 읽을 수 있으므로, 포트 4317은 신뢰하는 네트워크에서 사용하세요. 인터넷을 거칠 때는 gRPC를 TLS로 보내세요. OneUptime이 Let's Encrypt 인증서(`PROVISION_SSL=true`)나 [직접 준비한 인증서](#직접-준비한-인증서-사용)(`SSL_CERTIFICATE_FILE`)로 자체 주소를 직접 HTTPS로 제공할 때는 포트 443으로 보내고, 그렇지 않으면 직접 운영하는 프록시를 거쳐 보내세요.

### 자체 프록시를 통해

프록시가 TLS를 종료하므로 익스포터는 `insecure: true` 없이 TLS로 `oneuptime.example.com:443`에 보냅니다. [직접 운영하는 리버스 프록시 사용](#직접-운영하는-리버스-프록시-사용)에 나온 대로 설정하면 Caddy, Traefik, HAProxy, Apache는 gRPC도 다른 모든 것과 함께 넘겨줍니다. Nginx는 기본적으로 트레일러를 넘겨주지 않는데, gRPC는 OneUptime이 텔레메트리를 받았는지를 트레일러로 알려 줍니다. 그래서 Nginx의 구성은 gRPC를 TLS 없는 HTTP/2로 포트 4317에 보냅니다.

다른 프록시는 익스포터에서 HTTP/2를 받아야 하며, 트레일러를 넘겨주거나 `/opentelemetry.proto.collector.`로 시작하는 경로도 포트 4317로 보내야 합니다. 프록시가 다른 머신에 있다면 `127.0.0.1:4317`이 아니라 이 서버의 포트 4317입니다. 그 포트에는 프록시만 닿게 하세요.

### 포트 닫기

`config.env`에서 설정을 비워 두고 `npm start`를 실행하세요:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

HTTP를 통한 OTLP는 `ONEUPTIME_HTTP_PORT`에서 계속 동작합니다. 이 설정이 생기기 전의 `config.env`에는 이 설정의 줄이 없으므로, `npm run update`가 그 줄을 추가할 때까지 포트는 닫혀 있습니다. `NGINX_HTTP2=off`도 이 포트의 gRPC를 끕니다.

`npm run doctor`는 익스포터처럼 키 없이 이 포트를 호출해 보고, OneUptime이 응답하는지 알려 줍니다.

## 방문자 주소

OneUptime은 방문자가 접속해 오는 주소로 각 방문자를 셉니다. 로그인 제한, 그 밖의 주소별 제한, 상태 페이지와 대시보드의 IP 허용 목록이 모두 이 주소를 읽습니다. 다음 세 구성에서는 이 주소가 방문자 자신의 주소가 되도록 설정이 필요합니다:

| 구성 | 설정 |
| --- | --- |
| 사람들이 IPv6로 OneUptime에 접속함(예: `AAAA` 레코드를 통해) | `docker-compose.override.yml`에서 OneUptime 네트워크의 IPv6 켜기 |
| OneUptime 앞에 직접 운영하는 리버스 프록시가 있음 | `TRUSTED_PROXY_HOPS=2`, 그리고 `127.0.0.1`에 공개한 ingress([직접 운영하는 리버스 프록시 사용](#직접-운영하는-리버스-프록시-사용) 참고) |
| 각 연결을 직접 종료하는 로드 밸런서가 앞에 있음: DigitalOcean이나 Hetzner의 로드 밸런서, Linode NodeBalancer, AWS Classic Load Balancer, HAProxy | `INGRESS_PROXY_PROTOCOL=true`, 그리고 로드 밸런서의 주소([PROXY 프로토콜을 보내는 로드 밸런서 뒤에서](#proxy-프로토콜을-보내는-로드-밸런서-뒤에서) 참고) |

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

### PROXY 프로토콜을 보내는 로드 밸런서 뒤에서

각 연결을 직접 종료하는 로드 밸런서는 모든 방문자를 자신의 주소에서 OneUptime으로 넘기므로, OneUptime은 이들을 모두 한 명의 방문자로 셉니다. 이런 로드 밸런서는 대부분 각 연결의 시작에서 방문자를 알려 주는 PROXY 프로토콜을 보낼 수 있습니다. DigitalOcean과 Hetzner의 로드 밸런서 설정에서는 **Proxy Protocol**이라는 스위치이고, Linode NodeBalancer에서는 각 포트 구성의 **Proxy Protocol**입니다.

로드 밸런서와 `config.env`에서 동시에 켜세요. 켜져 있으면 ingress는 `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT`, `ONEUPTIME_OTLP_GRPC_PORT`가 게시하는 포트에서 PROXY 프로토콜로 시작하는 연결만 받고, 그 밖의 연결은 끊습니다:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`는 로드 밸런서가 이 서버에 연결해 오는 주소를 쉼표로 구분한 것으로, 로드 밸런서의 사설 네트워크 범위나 로드 밸런서 자신의 주소입니다. OneUptime은 이 주소에서 온 연결에서만 PROXY 프로토콜이 알려 주는 방문자 주소를 받아들이며, 다른 곳에서 온 연결은 자신의 주소를 그대로 유지합니다. 그런 다음 `npm start`를 실행하세요. 주소 없이 스위치가 켜져 있으면 시작이 멈춥니다.

클라우드 제공업체의 방화벽으로 로드 밸런서 외에는 아무것도 이 포트에 닿지 못하게 하세요. 신뢰하는 주소에서 이 포트에 닿는 누구든 어떤 주소든 자신의 주소라고 내세울 수 있습니다.

함께 제공되는 프로브, `npm start` 마지막의 확인, `npm run doctor`처럼 이 서버 자신이 보내는 요청은 `127.0.0.1:7848`로 가며, PROXY 프로토콜이 켜져 있는 동안 ingress는 이곳에서 PROXY 프로토콜 없이 요청을 받습니다. `npm start`가 프로브를 그곳으로 옮기고 그 사실을 알려 줍니다. `TRUSTED_PROXY_HOPS`는 그대로 두세요. PROXY 프로토콜을 보내는 로드 밸런서는 `X-Forwarded-For`를 추가하지 않습니다.

[독립 실행 빠른 시작](#독립-실행-빠른-시작-클론-없음-nodejs-없음)은 두 설정을 `.env`에서 받습니다. 빠른 시작의 프로브는 빠른 시작 자체 네트워크에서 이름으로 ingress에 닿으므로, 같은 `.env`에 `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848`을 설정해 그곳에서도 PROXY 프로토콜 없이 요청을 받는 포트를 가리키게 하세요. 그렇지 않으면 프로브가 연결 끊김으로 표시되고 어떤 모니터도 실행하지 않습니다.

끄려면 `config.env`의 `INGRESS_PROXY_PROTOCOL`을 비우고, 로드 밸런서에서도 끈 다음 `npm start`를 실행하세요.

여러 사람이 같은 사설 네트워크 주소에서 로그인하면 Admin Dashboard의 **OneUptime 상태** 페이지가 이를 알리고, 이를 바꾸는 설정도 알려 줍니다.

## 아웃바운드 프록시 뒤에서

이 서버가 프록시를 통해서만 인터넷에 닿는다면 OneUptime의 세 부분에 프록시가 필요합니다. 각 부분은 프록시를 각자의 위치에서 받습니다:

| 인터넷에 닿는 것 | 프록시를 설정하는 곳 |
| --- | --- |
| OneUptime의 앱과 글로벌 Runner, 그리고 확장 오버레이의 워커, 크리티컬 워커, 텔레메트리 라이터: 이메일 및 SMS 공급자, Slack, Microsoft Teams, 웹훅, LLM 공급자, Let's Encrypt | `config.env`의 `HTTPS_PROXY`, `HTTP_PROXY`, `NO_PROXY` |
| 모니터링하는 사이트에 접속하는 프로브 | `config.env`의 `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL`, `GLOBAL_PROBE_1_NO_PROXY` |
| OneUptime의 이미지를 받는 Docker | Docker 데몬 자체의 프록시 |

`npm start`는 무엇이든 받기 전에, 프록시가 설정되어 있는데 Docker 데몬에는 프록시가 없을 때, 그리고 셸에는 `config.env`가 지정하지 않은 프록시가 있을 때 경고합니다.

:::steps
### config.env에 프록시 설정하기

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

사용자 이름과 비밀번호는 퍼센트 인코딩해 URL에 넣습니다. 비밀번호가 `p@ss`라면 `http://user:p%40ss@proxy.corp.example:3128`입니다. 프록시는 컨테이너가 닿을 수 있는 주소로 지정하세요. 컨테이너 안에서 `127.0.0.1`과 `localhost`는 이 서버가 아니라 컨테이너 자신입니다.

OneUptime 자체 서비스는 항상 직접 연결됩니다. `NO_PROXY`에는 직접 연결할 그 밖의 호스트를 쉼표로 구분해 지정합니다. 이름, `.corp.example` 같은 접미사, `10.0.0.0/8` 같은 범위를 쓸 수 있습니다. 이 줄들이 생기기 전의 `config.env`에는 이 줄들이 없으며, `npm run update`가 추가합니다.

### Docker 데몬에 프록시 설정하기

Linux에서는 Docker 서비스의 드롭인 파일을 여세요:

```bash
sudo systemctl edit docker
```

다음 줄을 추가하고 저장하세요:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Docker를 다시 시작하세요. 다시 시작하는 동안 OneUptime의 컨테이너가 멈춥니다:

```bash
sudo systemctl restart docker
```

이제 `docker info`가 프록시를 `HTTP Proxy`와 `HTTPS Proxy`로 보여 줍니다. Docker Desktop에서는 대신 Docker Desktop 자체 설정의 Resources 아래 Proxies에서 설정하세요.

### 프록시와 함께 OneUptime 시작하기

```bash
npm start
```

컨테이너가 프록시와 함께 다시 만들어집니다. `docker compose restart`는 `config.env`를 다시 읽지 않습니다.
:::

서버가 무엇을 쓰는지 보려면 Admin Dashboard에서 지원 번들을 여세요. 지원 번들의 `outboundProxy`는 프록시를 호스트와 포트로 알려 줄 뿐 사용자 이름이나 비밀번호는 절대 보여 주지 않으며, `NO_PROXY`가 무엇이든 직접 연결되는 호스트를 나열합니다. 어떤 연결이 프록시를 쓰는지는 [프라이빗 네트워크 접근](/docs/self-hosted/private-network-access#아웃바운드-프록시-뒤에서)을 참고하세요.

## 자체 인증 기관 신뢰하기

OneUptime은 공개 인증 기관을 신뢰합니다. 자체 인증 기관이 서명한 인증서를 가진 서버는 OneUptime이 그 인증 기관도 신뢰하기 전까지 거부됩니다. SMTP 릴레이, SSO 공급자, 웹후크, 모니터링하는 사이트, TLS를 검사하는 프록시가 그렇습니다. 설정 하나로 OneUptime의 모든 부분이 그 인증 기관을 신뢰하게 됩니다.

:::steps
### 서버에 인증서 두기

인증 기관의 인증서를 OneUptime 폴더의 `certs` 폴더에 복사하고, 서버의 모든 사용자가 읽을 수 있게 하세요:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

파일은 PEM 형식이며 `-----BEGIN CERTIFICATE-----`로 시작합니다. 여러 인증 기관을 신뢰하려면 그 인증서들을 파일에 차례로 넣으세요. DER 형식의 인증서는 `openssl x509 -inform der -in ca.crt -out ca.pem`으로 변환합니다. Git은 `certs` 폴더에 있는 여러분의 파일을 건드리지 않습니다.

### config.env에 파일 지정하기

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

`/`로 시작하지 않는 경로는 OneUptime 폴더를 기준으로 읽습니다. 이 설정이 생기기 전의 `config.env`에는 이 줄이 없으며, `npm run update`가 추가합니다.

### 자체 인증 기관과 함께 OneUptime 시작하기

```bash
npm start
```

`npm start`는 먼저 파일을 확인합니다. 파일이 없거나 인증서가 들어 있지 않으면 멈추고, OneUptime이 신뢰하는 인증 기관이 몇 개인지 알려 줍니다.
:::

Docker Compose는 이 파일을 앱, ingress, 프로브, 글로벌 Runner에, 그리고 확장 오버레이의 워커, 크리티컬 워커, 텔레메트리 라이터에 읽기 전용으로 마운트합니다. 이들은 각각 공개 인증 기관과 함께 이 파일도 신뢰합니다. 이메일, SSO, 웹훅, LLM 공급자, Let's Encrypt나 [자체 ACME 서버](#다른-acme-서버에서-또는-dns로-인증서-주문하기), 그리고 모든 모니터가 해당합니다. 프로브는 시작할 때 합성 모니터의 브라우저에도 이 파일을 줍니다. [독립 실행 빠른 시작](#독립-실행-빠른-시작-클론-없음-nodejs-없음)도 같은 방식으로 앱, ingress, 프로브, 글로벌 Runner, doctor에 이 파일을 마운트합니다. 빠른 시작의 `.env`에 `compose.quickstart.yml`이 있는 폴더를 기준으로 `TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem`처럼 지정한 다음 `docker compose -f compose.quickstart.yml up -d`를 실행하세요. 파일을 확인하는 `npm start`는 없습니다. 파일이 없으면 어떤 컨테이너도 교체하기 전에 시작이 멈춥니다.

각 컨테이너는 시작할 때 파일을 읽습니다. 파일의 내용을 바꾼 뒤에는 OneUptime을 다시 시작하세요:

```bash
npm stop
npm start
```

`config.env`의 `NODE_EXTRA_CA_CERTS`와 `NODE_TLS_REJECT_UNAUTHORIZED`는 어떤 컨테이너에도 전달되지 않으므로 아무것도 바꾸지 않습니다. `npm run doctor`는 이 설정을 찾으면 그렇다고 알려 줍니다. 이런 서버에 닿으려고 인증서 검사를 끄지 마세요. 그러면 네트워크의 누구나 OneUptime이 보내는 내용을 읽고 바꿀 수 있습니다.

`TWILIO_CA_BUNDLE`을 설정하면, OneUptime이 Twilio로 보내는 요청은 여기에 지정된 인증 기관만 신뢰합니다. 공개 인증 기관도, 자체 인증 기관도 신뢰하지 않습니다. 비워 두면 그 요청은 둘 다 신뢰합니다.

Admin Dashboard의 **OneUptime 상태**는 자체 인증 기관 중 하나가 만료되기 30일 전에 경고하고, 하나가 만료되었거나 파일을 읽을 수 없을 때 알려 줍니다. 지원 번들은 `trustedCaCertificates`에 각 인증 기관의 이름, 발급자, 만료일, 지문을 나열하며, 파일 자체는 절대 담지 않습니다.

## 프로덕션 체크리스트

Docker Compose는 서버 한 대에서 각 서비스를 하나씩 실행하므로 작은 팀과 홈랩에 알맞습니다. 이에 의존하기 전에 이 목록을 점검하세요.

| 영역 | 할 일 |
| --- | --- |
| **비밀 값** | `config.env`의 어떤 값도 `please-change-this-to-random-value` 자리 표시자로 남아 있지 않습니다. [임의의 비밀 값 생성](#임의의-비밀-값-생성)을 참고하세요. 자리 표시자 `DATABASE_PASSWORD`로 시작한 설치는 [데이터베이스 비밀번호 바꾸기](#데이터베이스-비밀번호-바꾸기)를 참고하세요. `config.env`는 여러분만 읽을 수 있습니다. 서버의 다른 사용자가 읽을 수 있으면 `npm run doctor`가 알려 주고, `npm run doctor -- --fix`가 이를 바로잡습니다. [시크릿 저장소에 비밀 값 보관하기](/docs/self-hosted/hardening#시크릿-저장소에-비밀-값-보관하기)를 참고하세요. |
| **HTTPS** | 사람들이 HTTPS로 OneUptime에 접근하고 `HTTP_PROTOCOL=https`가 설정되어 있습니다. [HTTPS 설정](#https-설정)을 참고하세요. |
| **가입** | 팀의 계정이 갖춰지면 Admin Dashboard의 **설정 > 인증**에서 **가입 허용**을 끕니다. |
| **로그인 링크** | 로그인 페이지에서 로그인 링크를 이메일로 받을 수 있으며, 여기에는 메일 서버가 필요합니다. 원하지 않으면 Admin Dashboard의 **설정 > 인증**에서 **이메일로 보낸 링크로 로그인 허용**을 끕니다. [이메일로 받은 링크로 로그인](/docs/introduction/your-account#이메일로-받은-링크로-로그인)을 참고하세요. |
| **방화벽** | 인터넷에는 포트 80과 443(그리고 SSH)만 열려 있습니다. OneUptime은 PostgreSQL의 포트 5400을 `127.0.0.1`에만 게시합니다. 직접 게시하는 다른 포트는 클라우드 공급자의 방화벽으로 닫으세요. `ufw` 규칙은 Docker가 게시하는 포트에 적용되지 않습니다. |
| **부팅 시 시작** | Docker가 부팅할 때마다 시작되므로 재부팅 후에도 OneUptime이 다시 올라옵니다. systemd가 있는 서버에서는 `systemctl is-enabled docker`가 `enabled`를 출력합니다. 출력하지 않으면 `sudo systemctl enable docker`를 실행하세요. 설치 프로그램이 이 설정을 켜며, 꺼져 있으면 `npm start`와 `npm run doctor`가 알려 줍니다. |
| **방문자 주소** | Admin Dashboard의 **OneUptime 상태** 페이지가 여러 사람이 한 주소에서 로그인한다고 알리지 않습니다. [방문자 주소](#방문자-주소)를 참고하세요. |
| **백업** | PostgreSQL을 매일 백업하고 사본을 서버 밖으로 옮깁니다. [백업과 복원](#백업과-복원)을 참고하세요. 복원 훈련을 마쳤습니다. [재해 복구](/docs/installation/disaster-recovery#복원-미리-연습하기)를 참고하세요. |
| **이메일** | OneUptime이 초대와 알림을 보낼 수 있도록 Admin Dashboard의 **설정 > 알림 > 이메일**에 메일 서버가 설정되어 있습니다. [SMTP](/docs/emails/smtp)를 참고하세요. |
| **디스크** | 여유 공간을 지켜봅니다. ClickHouse는 보관하는 텔레메트리에 따라 커집니다([사이징 및 용량 계획](/docs/installation/sizing) 참고). 각 컨테이너의 로그는 최대 50 MB(회전 파일 3개)로 제한됩니다. Docker의 데이터 루트가 늘릴 여유가 있는 디스크에 있습니다. [OneUptime의 데이터를 전용 디스크에 두기](#oneuptime의-데이터를-전용-디스크에-두기)를 참고하세요. |
| **업데이트** | OneUptime을 적어도 일주일에 한 번 업데이트합니다. 릴리스는 자주 나옵니다. [OneUptime 업데이트](#oneuptime-업데이트)를 참고하세요. |
| **외부 감시** | OneUptime이 멈추면 OneUptime 바깥의 누군가가 알게 됩니다. [OneUptime 바깥에서 지켜보기](#oneuptime-바깥에서-지켜보기)를 참고하세요. |
| **자체 메트릭** | OneUptime이 자신의 메트릭, 트레이스, 로그를 바깥의 시스템으로 보내고, 그 시스템이 이를 보고 경고합니다. [OneUptime 모니터링](/docs/self-hosted/monitor-oneuptime)을 참고하세요. |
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

PostgreSQL에는 모니터, 인시던트, 상태 페이지, 사용자 등 여러분이 설정한 모든 것이 들어 있습니다. `npm run backup`은 이를 `Backups` 폴더의 파일로 덤프하고, `npm start`는 이 백업이 매일 밤 실행되도록 예약합니다. Enterprise Edition은 Admin Dashboard에서 PostgreSQL과 ClickHouse를 여러분 소유의 저장소로 일정에 따라 백업할 수도 있습니다. [백업](/docs/installation/backups)을 참고하세요. [재해 복구](/docs/installation/disaster-recovery)에서는 백업 방식마다 잃을 수 있는 데이터의 양과 복원을 미리 연습하는 방법을 설명합니다.

:::steps
### 백업 스크립트에 데이터베이스 비밀번호 알려 주기

`config.env`에서 `DATABASE_BACKUP_PASSWORD`를 비워 두면 `DATABASE_PASSWORD`를 자동으로 재사용합니다(외부 PostgreSQL을 쓰는 경우 전용 비밀번호를 설정하세요).

### 백업 실행

```bash
npm run backup
```

`sudo` 없이 Docker를 직접 실행하며, 시작한 시각(UTC)과 백업을 만든 OneUptime 버전을 이름에 담은 `Backups/db-<date>T<time>Z-v<version>.backup`을 기록합니다. 백업이 성공하면 그보다 `BACKUP_KEEP_DAYS`일 넘게 앞서 만든 백업을 삭제하며(기본값 14, 0이면 모두 보관), 폴더의 여유 공간이 마지막 백업 크기에 그 5분의 1을 더한 것보다 적으면 데이터베이스가 있는 디스크를 가득 채우는 대신 시작을 거부합니다. `config.env`(특히 `ENCRYPTION_SECRET`, 또는 `ENCRYPTION_SECRET_FILE`이 가리키는 파일)는 따로 백업하세요. `config.env`를 소유한 사용자나 root로 실행하세요. 다른 사람은 비공개 `config.env`를 읽을 수 없습니다.

실행할 때마다 결과가 OneUptime에 전달되므로, Admin Dashboard의 서버 설정에 마지막 백업이 언제 끝났는지 표시되고, 백업이 실패했거나 마지막 백업이 일주일보다 오래되었으면 그렇게 표시됩니다. 덤프가 실패한 실행은 그렇게 알리고 오류로 끝나므로 cron 작업도 알 수 있습니다.

백업이 실패하거나 일주일 동안 하나도 만들어지지 않으면 OneUptime 상태에 고쳐야 할 것으로 표시되고, 마스터 관리자는 자신의 [중단 알림](/docs/emails/email-providers#이메일이나-프로브가-멈추면-알림-받기)으로 이를 전달받으며, 백업이 다시 동작하면 한 번 더 전달받습니다.

### 야간 백업 확인

`npm start`는 `npm run backup`을 이 서버 시각으로 매일 03:00에 실행되도록 예약합니다. root로 실행될 때는 systemd 타이머 `oneuptime-backup.timer`로, 그렇지 않으면 `/etc/cron.d/oneuptime-backup`에, 그것도 안 되면 여러분의 crontab에 예약합니다. 예약된 실행은 매번 한 일을 `Backups/backup.log`에 기록하며, 덤프 외에 디스크에 2 GB의 여유 공간을 남깁니다(20 GB보다 작은 디스크에서는 디스크의 10분의 1). 공간이 그보다 적으면 덤프를 만들지 않으며, 서버 설정에 디스크 공간이 부족해 백업이 실패했다고 표시됩니다. systemd 타이머라면 다음 명령으로 다음 실행 시각을 볼 수 있습니다:

```bash
systemctl list-timers oneuptime-backup.timer
```

crontab에 예약되었다면 `crontab -l`로 볼 수 있습니다. 다른 시각에 백업하려면 `config.env`에 `BACKUP_AT`을 설정하고(예: `BACKUP_AT=01:30`) `npm start`를 실행하세요. 예약을 끄려면 `BACKUP_SCHEDULE=off`를 설정하고 `npm start`를 실행하세요. 예약이 없거나 오래되었으면 `npm run doctor`가 알려 주고, `npm run doctor -- --fix`가 예약을 되돌려 놓습니다. Enterprise Edition의 예약 백업이 켜져 있거나 여러분이 직접 만든 cron 작업이 `npm run backup`을 실행하는 동안에는 `npm start`가 아무것도 예약하지 않습니다. `backup.sh`와 `restore.sh`는 자신이 있는 폴더에서 실행되므로 `bash /opt/oneuptime/backup.sh`는 어느 폴더에서나 동작합니다.

### 백업이 복원되는지 확인

기록된 백업이 곧 복원되는 백업은 아닙니다. 백업을 확인하려면 다음을 실행하세요:

```bash
npm run backup -- --verify
```

백업이 끝나면 `pg_restore --exit-on-error`로 Docker 안의 임시 PostgreSQL에 덤프를 복원하고, 그 안의 프로젝트 수를 센 뒤 임시 PostgreSQL을 제거합니다. OneUptime이 쓰는 것은 아무것도 바뀌지 않습니다. 덤프가 복원되지 않으면 실행이 그 이유를 알리고 오류로 끝나며, 덤프는 보관됩니다. `config.env`에 `BACKUP_VERIFY=weekly`를 설정하면 야간 백업이 일주일에 한 번 자신의 덤프를 확인하며, 확인을 통과하지 못한 뒤에는 매일 밤 확인합니다.

확인에는 데이터베이스의 두 번째 사본을 위한 여유 디스크 공간이 Docker가 데이터를 보관하는 곳에 필요합니다. 공간이 부족하거나 Docker가 임시 PostgreSQL을 시작하지 못하면 확인은 실행되지 않습니다. 실행이 그 이유를 알리고 오류로 끝나며, 백업은 보관됩니다. 각 확인은 결과를 OneUptime에 알리므로, 서버 설정에 백업이 마지막으로 복원된 시각과 복원에 걸린 시간이 표시됩니다. `BACKUP_VERIFY=weekly`인데 30일 동안 통과한 확인이 없으면, 서버 설정에 백업이 복원 가능하다고 입증되지 않았다고 표시됩니다.

### 백업을 서버 밖으로 복사

데이터베이스와 같은 디스크에 있는 백업은 그 디스크를 잃으면 함께 사라집니다.

`config.env`에 `BACKUP_OFFSITE_DESTINATION`을 설정하면, `npm run backup`은 만드는 백업마다 그곳에 복사하고, 사본의 크기가 백업과 같은지 확인한 뒤, 그곳에 있는 사본 중 이번 백업보다 `BACKUP_KEEP_DAYS`일 넘게 앞서 만든 것을 삭제합니다. 방금 만든 사본은 절대 삭제하지 않습니다. 복사에는 `rclone/rclone` Docker 이미지 안의 rclone을 쓰므로 따로 설치할 것이 없습니다. 기본 제공 상태처럼 비워 두면 백업은 이 서버에만 남습니다. `BACKUP_OFFSITE_DESTINATION`은 다음 중 하나입니다:

- `s3://my-bucket/oneuptime`: Amazon S3 버킷 안의 폴더입니다. 버킷의 리전은 `BACKUP_OFFSITE_REGION`에(비어 있으면 `us-east-1`), 액세스 키는 `BACKUP_OFFSITE_ACCESS_KEY_ID`와 `BACKUP_OFFSITE_SECRET_ACCESS_KEY`에 넣으세요. 인스턴스 역할이 그 버킷을 쓸 수 있는 서버에서는 액세스 키를 둘 다 비워 두세요.
- MinIO, Cloudflare R2, Backblaze B2, Wasabi처럼 S3 방식으로 통신하는 저장소도 같은 형식을 쓰며, 그 주소는 `BACKUP_OFFSITE_ENDPOINT`에 넣습니다(예: `https://<account-id>.r2.cloudflarestorage.com`).
- `sftp://backup@nas.example.com/oneuptime`: SSH로 접속하는 서버의 폴더입니다. 경로는 그 서버의 루트에서 시작하므로, `sftp://backup@nas.example.com/~/oneuptime`은 `backup`의 홈 폴더 안의 폴더이고, `nas.example.com:2222`는 포트 2222로 연결합니다. 로그인에는 `BACKUP_OFFSITE_SSH_KEY`가 가리키는 개인 키를 쓰고, 없으면 `~/.ssh/id_ed25519`, `id_ecdsa` 또는 `id_rsa`를 쓰며, 키가 `~/.ssh/known_hosts`에 있는 서버에만 접속합니다. 키를 그곳에 넣으려면 `ssh`로 한 번 접속하세요. 이 파일들은 백업을 실행하는 사용자의 파일이며, 야간 백업은 `npm start`를 실행한 사용자로 실행됩니다.
- `/mnt/nas/oneuptime`: 이 서버의 폴더로, 그곳에 마운트한 네트워크 공유일 수도 있습니다.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

키나 SSH 계정은 그곳에서 파일을 쓰고, 읽고, 나열하고, 삭제할 수 있어야 합니다. `npm run doctor`는 테스트 파일로 이 작업을 하나씩 해 보고 어느 것이 실패했는지 알려 주므로, 실수가 있으면 그날 밤 백업 전에 드러납니다. 키와 암호 문구는 절대 화면에 표시되거나 `Backups/backup.log`에 기록되지 않습니다. 아래에 설명된, `--with-clickhouse`가 쓰는 ClickHouse 내보내기는 덤프와 함께 복사됩니다. 각 파일이 그곳에서 여기와 같은 크기인지 확인하며, 그곳에서 덤프와 함께 삭제됩니다. `File(...)`로 가는 ClickHouse 네이티브 백업은 복사되지 않습니다. 이 백업은 이 서버의 `oneuptime_clickhouse` 볼륨에 남습니다. 이 백업도 서버 밖에 두려면 `S3(...)`에 쓰거나 `--with-clickhouse`를 사용하세요.

복사가 실패하면 백업은 `Backups` 폴더에 남고, 실행이 그 이유를 알리고 오류로 끝나며, 서버 설정에 백업이 실패한 것으로 표시됩니다. 마지막 백업이 서버 밖으로 복사되지 않았다고 알려 줍니다. 그렇지 않으면 서버 설정은 마지막 백업이 서버 밖으로 복사되었는지, 아니면 이 서버에만 있는지 알려 줍니다. 완전히 복사되지 않은 ClickHouse 내보내기도 복사 실패이며, 그중 복사된 부분은 그곳에서 삭제됩니다. ClickHouse 부분이 `File(...)`로 가는 네이티브 백업이면, 서버 설정은 백업이 ClickHouse 부분을 제외하고 서버 밖으로 복사되었다고 알려 줍니다.

복원에 필요한 `ENCRYPTION_SECRET`이 들어 있는 `config.env`도 복사하려면 `BACKUP_OFFSITE_INCLUDE_CONFIG=true`를 설정하고 `BACKUP_OFFSITE_PASSPHRASE`에 긴 암호 문구를 넣으세요. 그러면 각 백업 옆에 `config.env`가 그 암호 문구로 암호화되어 `config-<date>T<time>Z-v<version>.env.enc`로 복사됩니다. 이를 읽으려면 OpenSSL 1.1.1 이상에서 다음을 실행하세요. 암호 문구를 묻습니다:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

암호 문구는 비밀번호 관리자처럼 이 서버가 아닌 곳에 보관하세요. 암호 문구가 없으면 `config.env`의 사본을 읽을 수 없습니다.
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

`--with-clickhouse`는 행을 담고 있는 각 테이블을 한 번만 저장하며, 그 위에 만들어진 테이블과 뷰는 저장하지 않습니다. 이들은 OneUptime이 직접 다시 만듭니다. 행은 압축되지 않은 채로 기록되며, 폴더에 공간이 부족하면 실행이 거부됩니다. 두 방법 모두 보안 이벤트의 주소 보관소와 사용자 보관소는 저장하지 않습니다. 이 보관소들은 주소나 사용자가 누구였는지를 30일 동안만 보관합니다.

네이티브 백업의 대상에서 `{BACKUP}`은 덤프의 이름으로 바뀌므로 백업마다 고유한 자리가 생깁니다. ClickHouse는 어떤 백업도 덮어쓰지 않으므로, `{DAY}`가 들어간 대상은 한 달 뒤 그날의 백업이 이미 있을 때 실패합니다. `File(...)` 백업에는 ClickHouse 디스크의 여유 공간이 필요하며, 공간이 부족하면 실행이 거부됩니다. 이 백업은 덤프와 함께 삭제됩니다. S3에 있는 백업은 버킷 자체의 수명 주기 규칙이 삭제할 때까지 남습니다. 키는 명령줄이나 백업이 출력하는 내용에 절대 나타나지 않습니다.

실행 중 ClickHouse 부분이 실패하면 실행은 오류로 끝나고, 서버 설정에 백업이 실패한 것으로 표시됩니다. PostgreSQL은 백업되었지만 ClickHouse 백업은 실패했다고 알려 줍니다.

PostgreSQL과 함께 ClickHouse를 복원하려면 `npm run restore -- --with-clickhouse`를 실행하세요. 내보낸 데이터를 새 ClickHouse 데이터베이스에 복원한 다음에야 OneUptime의 데이터베이스 자리에 놓으며, 기존 데이터베이스는 구체화된 뷰 없이 `oneuptime_old_<time>`으로 보관합니다. 어느 단계든 실패하면 ClickHouse의 데이터베이스는 그대로 유지됩니다. 복원된 데이터에 문제가 없으면 복원이 끝에 출력하는 명령으로 이전 데이터베이스를 삭제하세요.

대신 네이티브 백업을 복원하려면 `npm run restore -- --clickhouse-native-restore`를 실행하세요. 같은 방식으로 복원됩니다. 백업은 저장 위치를 키 없이 덤프 옆의 `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt`에 기록하므로, S3에 있는 백업은 `CLICKHOUSE_BACKUP_DESTINATION`의 키로 복원됩니다. 백업에 내보낸 데이터가 없으면 `--with-clickhouse`도 이 백업을 복원합니다. 다른 위치에서 복원하려면 위치를 지정하세요: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

PostgreSQL을 복원하려면 PostgreSQL을 실행 중인 상태로 두고 `config.env`에 `DATABASE_RESTORE_*`를 설정하세요(`DATABASE_RESTORE_PASSWORD`를 비워 두면 `DATABASE_PASSWORD`를 재사용합니다). 그런 다음 `npm run restore`(또는 `bash restore.sh`)를 실행하세요. `Backups` 폴더의 가장 최근 백업을 복원하며, 확인을 묻기 전에 그 백업이 언제 만들어졌는지, 얼마나 오래되었는지, 그 크기와 그것을 만든 버전을 보여 주고, 가장 최근 백업 다섯 개를 나열합니다. 다른 백업을 복원하려면 `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`처럼 그 이름을 지정하거나, `DATABASE_RESTORE_FILENAME`을 그 이름으로 설정하세요. 이전 릴리스가 `db-<day of the month>.backup`이라는 이름으로 만든 백업도 같은 방식으로 복원됩니다. 확인을 묻기 전에 `ENCRYPTION_SECRET`이 백업을 암호화한 키인지도 확인하고, 아니면 멈춥니다. 그럴 때는 `ENCRYPTION_SECRET`을 백업을 만든 설치에서 쓰던 값으로 설정한 다음 다시 실행하세요. `ENCRYPTION_SECRET`을 교체하는 동안 만든 백업에는 그 교체의 두 키가 모두 필요하며, 백업을 만든 설치에 있던 그대로 설정해야 합니다. 새 키는 `ENCRYPTION_SECRET`으로, 그 키가 대체한 키는 `ENCRYPTION_SECRET_PREVIOUS`로 설정하세요.

복원은 OneUptime을 직접 멈췄다가 마지막에 다시 시작하므로, OneUptime은 실행 중인 상태로 두세요. 무엇이든 바꾸기 전에 현재 데이터베이스를 `Backups/before-restore-<date>T<time>Z-v<version>.backup`에 저장합니다(`npm run restore -- --no-safety-backup`은 이 단계를 건너뜁니다). 백업을 새 데이터베이스에 복원하고 설치된 OneUptime 버전까지 올린 다음에야 OneUptime의 데이터베이스 자리에 놓으며, 기존 데이터베이스는 `oneuptimedb_old_<time>`으로 보관합니다. 어느 단계든 실패하면 어느 단계인지 알려 주며, OneUptime의 데이터베이스는 그대로 남습니다. 복원된 데이터에 문제가 없으면 복원이 마지막에 출력하는 명령으로 기존 데이터베이스를 삭제하세요.

백업은 그것을 만든 OneUptime 버전이나 그보다 새로운 버전에 복원됩니다. 이전 버전이 만든 백업으로 그 버전으로 돌아가려면 `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback`을 실행하세요. [Docker Compose에서 되돌리기](/docs/installation/upgrading#docker-compose에서-되돌리기)에서 설명하듯이 그 버전을 체크아웃하고, 시작하기 전에 백업을 데이터베이스 자리에 넣습니다. `npm run rollback`은 14.0.94까지 되돌아갈 수 있습니다. 그보다 이전 버전이라면 그 절에서 말하는 대로 태그를 체크아웃하고 `APP_TAG`를 그 버전으로 설정한 다음, 그 버전이 만든 백업을 복원하세요. 직접 운영하는 PostgreSQL(`DATABASE_RESTORE_HOST`)이라면 그 사용자에게 데이터베이스를 만들 권한(`ALTER USER <user> CREATEDB;`)이 있어야 하며, 사용자가 OneUptime의 데이터베이스를 소유하거나 슈퍼유저여야 합니다.

> [!CAUTION]
> `restore.sh`는 데이터베이스 전체를 백업으로 바꿉니다. 백업이 만들어진 뒤 바뀐 것은 모두 OneUptime에서 사라집니다. 시작하기 전에 묻습니다. 보여 주는 백업과 데이터베이스 이름을 확인하세요.

## 필요한 것만 실행하기

많은 서버가 웹사이트를 감시하고 상태 페이지를 게시하는 것처럼 한 가지 일을 위해 OneUptime을 실행합니다. 마스터 관리자는 아무도 쓰지 않는 제품을 서버의 모든 프로젝트에서 한 번에 끌 수 있습니다. Admin Dashboard의 **설정 > 제품**에서 끕니다.

- **프리셋**은 클릭 한 번으로 모든 스위치를 설정합니다. **모니터링 및 상태 페이지**는 모니터, 인시던트, 온콜, 상태 페이지, 예정된 유지 관리를 남기고, **인시던트 대응**은 경고, SLOs, 워크플로, 런북을 더하며, **전체**는 모든 제품을 남깁니다. **제품을 하나씩 선택**에서는 제품 하나를 켜거나 끕니다. 사용자, 팀, 프로젝트 설정은 항상 켜져 있습니다.
- 꺼진 제품은 모든 프로젝트의 **제품** 메뉴, 홈, 검색에서 사라지며, **프로젝트 설정 > 제품**에는 꺼진 것으로 표시됩니다. 그 제품의 페이지로 가는 링크는 이 서버에서 제품이 꺼져 있다는 것과 누가 켤 수 있는지를 알려 줍니다.
- API, 워크플로, Slack·Microsoft Teams·Mattermost·Matrix 앱은 그 제품의 레코드를 만들거나 바꾸거나 삭제하는 것을 거부하며, AI에게 질문은 그 제품을 제외합니다. 켜져 있는 제품이 다른 제품의 레코드를 보여 주기 때문에 읽기는 계속 작동합니다. 예를 들어 인시던트는 자신의 모니터를 표시합니다.
- OneUptime AI는 해당 제품에 대해 어떤 작업도 시작하지 않습니다. 조사, 포스트모템 초안, 수정, 코드 수정, 인사이트 모두 시작하지 않습니다. 런북이 꺼져 있는 동안에도 런북은 자체 일정, 웹훅, 규칙으로는 실행되지만, 그 밖의 어떤 것도 런북을 시작하지 않습니다. 사람, 자동 복구, OneUptime AI, 보안 플레이북, 워크플로 모두 마찬가지입니다.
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

여섯 개의 서비스는 계속 실행됩니다: `ingress`, `app`, `probe-1`, `browser-runner`, `postgres`, `clickhouse`. ClickHouse는 남습니다. 모니터가 결과와 로그를 여기에 보관하기 때문입니다. Kubernetes에서는 Helm values에 `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true`, `globalRunner.enabled: false`를 설정합니다.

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

Docker의 메모리가 16 GB 미만인 서버에서는 `npm start`가 ClickHouse, Valkey, `probe-1`에 자체 메모리 제한을 주고 이를 `config.env`에 기록합니다. OneUptime 자체 서비스는 더 이상 Node.js를 실행하지 않고 설정할 제한도 없으므로, `npm start`는 대신 각 서비스를 위해 메모리의 일부를 남겨 둡니다. 그 양은 해당 서비스의 Node.js 힙이 가졌던 만큼입니다. 그러면 부하가 몰리는 순간에도 한 서비스가 서버 전체의 메모리를 바닥내는 대신 자신의 제한 안에서 동작합니다. PostgreSQL의 공유 버퍼와 남겨 둔 몫을 포함하면 제한의 합은 메모리의 약 5분의 4이며, `npm start`는 설정한 내용을 출력합니다.

| 설정 | 제한 대상 | 메모리 중 비율 | 최소 |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse(바이트) | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1`과 `browser-runner` 각각: 프로브 자체와 합성 실행의 브라우저 | — | 2048 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT`는 설정되는 모든 서버에서 2048 MB입니다. `browser-runner`에 1.5 GiB까지의 합성 실행 한 번이 들어갈 크기이므로, `probe-1`은 합성 실행을 한 번에 하나씩 하며, `browser-runner`는 시작할 때 로그에 그렇게 남깁니다. 실행 한 번의 브라우저는 보통 600에서 900 MiB이고 실행하는 동안에만 메모리를 쓰므로, 이 제한은 5분의 4에 포함되지 않습니다. `config.env`에 `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` 또는 `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`가 설정되어 있는 동안 `npm start`는 `probe-1`에 제한을 주지 않으며, 시작할 때마다 그렇게 알립니다. 릴리스 18.3.0 이하의 `config.env`는 이 값을 `4`와 `1610612736`으로 설정하는데, 각각 최대 1.5 GiB인 실행 네 개를 동시에 하는 것이라 2048 MB에 들어가지 않습니다. 제한이 설정되게 하려면 둘 다 비우세요.

`npm start`는 비어 있거나 없는 설정을 채우고, 직접 설정한 값은 유지합니다. 비운 설정은 다음 시작 때 다시 크기가 정해집니다. 16 GB 이상이면 아무것도 설정하지 않으며, 각 서비스가 자체 기본값을 유지합니다. 저사양 RAM 오버레이에서도 아무것도 설정하지 않습니다. 이 오버레이가 모든 컨테이너를 직접 제한하기 때문입니다. 이 설정이 생기기 전의 설치에는 `config.env`에 `VALKEY_MAX_MEMORY=2gb`가 있으며 `npm start`는 이를 유지합니다. 제한의 합이 메모리에 비해 너무 많다고 알리면 그 설정을 비우세요.

`npm start`는 제한을 정할 때 기준으로 삼은 메모리도 `config.env`에 `ONEUPTIME_MEMORY_SIZED_FOR`로 기록합니다. 서버 크기를 바꿀 때처럼 Docker의 메모리가 5% 넘게 달라지면, 자신이 기록한 값을 그대로 가진 제한을 모두 다시 정합니다. 16 GB 이상이고 확장 오버레이가 없으면 그 제한을 비워서 각 서비스가 다시 자체 기본값을 쓰게 합니다. 바꾼 제한은 하나하나 출력합니다. 여러분이 바꾼 제한은 설정한 그대로 유지되며, 그 값이 `npm start`가 줄 값의 절반보다 작으면 `npm start`가 시작할 때마다 알려 줍니다.

ClickHouse는 제한을 넘게 될 쿼리를 거부하고, 가득 찬 Valkey는 쓰기를 거부하며, 텔레메트리를 보내는 쪽은 이를 다시 시도합니다. 19.0.0 이전의 `config.env`에는 `APP_NODE_MAX_HEAP_MB`처럼 `npm start`가 기록한 Node.js 힙이 아직 남아 있을 수 있습니다. 이제 아무것도 이를 읽지 않으므로 `npm start`는 자신이 기록한 값 그대로인 것을 비우고, 직접 설정한 값은 서버가 이름을 들어 알립니다.

확장 오버레이를 쓰면 `npm start`는 16 GB 이상인 서버를 포함해 모든 서버에서 제한을 정하며, 오버레이의 `worker`, `critical-worker`, `telemetry-writer` 서비스의 복제본마다 몫을 남겨 둡니다. 오버레이의 Valkey는 `VALKEY_MAX_MEMORY` 대신 `SCALE_VALKEY_MAX_MEMORY`(비어 있으면 4 GB)를 받고, PostgreSQL은 1 GB의 공유 버퍼를 받습니다. 오버레이는 `COMPOSE_PROFILES`에 프로필이 하나라도 있을 때만 그 Valkey를 시작합니다. 오버레이만 쓰면 `npm start`는 Valkey를 계산하지 않고 그 4 GB를 ClickHouse에 남깁니다. 그래서 서비스의 몫은 더 작아지고, ClickHouse는 메모리의 85% 중 남은 만큼을 받습니다. 어떤 서비스에도 8096 MB보다 많이 남겨 두지 않습니다.

| 설정 | 제한 대상 | 메모리 중 비율 | 최소 |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse(바이트) | 85% 중 나머지 | 1024 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1`과 `browser-runner` 각각: 프로브 자체와 합성 실행의 브라우저 | 1/8 | 2048 MB |

16 GB 서버에서 모든 계층을 복제본 두 개로 실행하면 제한의 합은 메모리의 85%가 됩니다. `probe-1`은 16 GB 서버에서 합성 실행을 한 번에 하나, 32 GB에서 두 개, 64 GB에서 네 개 실행합니다. `WORKER_REPLICAS`, `CRITICAL_WORKER_REPLICAS` 또는 `TELEMETRY_WRITER_REPLICAS`로 복제본을 더 실행해 제한의 합이 메모리의 10분의 9를 넘으면, `npm start`가 낮춰야 할 설정을 알려 줍니다. 16 GB 이상인 서버에서 오버레이를 빼면 `npm start`가 자신이 기록한 제한을 비웁니다.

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

`config.env`가 오버레이를 지정하는 동안에는 `npm start`, `npm run update`와 그 밖의 npm 스크립트가 오버레이를 추가하며, `docker-compose.override.yml`을 두고 있으면 오버레이 뒤에 그 파일도 추가합니다. `SERVER_PRODUCTS=monitoring-and-status-pages`는 오버레이가 감당하도록 크기를 맞춘 제품인 모니터링, 상태 페이지, 인시던트, 온콜을 모든 프로젝트에 제공합니다. 오버레이를 쓰는 동안에는 `SERVER_PRODUCTS`가 무엇이든 텔레메트리 수집이 꺼져 있습니다.

Docker의 메모리가 8 GB 미만이면 설치 프로그램이 이 프로필을 실행할지 묻고, 터미널에서 실행한 `npm start`도 묻습니다. 답은 `config.env`에 기록되며, `ONEUPTIME_COMPOSE_OVERLAY=none`은 "아니요"라는 답을 기억하므로 둘 다 다시 묻지 않습니다. 전체 스택을 실행하려면 `ONEUPTIME_COMPOSE_OVERLAY=none`을 설정하고 `SERVER_PRODUCTS`를 원하는 제품으로 설정한 다음 `npm start`를 실행하세요. 이 가이드에서 예전에 안내한 대로 `COMPOSE_FILE`에 오버레이를 지정한 `config.env`도 계속 동작합니다.

### 확장 오버레이 및 선택 프로필 (16+ GB 서버)

`docker-compose.scale.yml`을 함께 적용하면 PostgreSQL, ClickHouse, Valkey 메모리 한도를 높이고 필요에 따라 Docker Compose 프로필로 전용 `worker`, `critical-worker`, `telemetry-writer`, `pgbouncer` 계층을 분리할 수 있습니다.

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
WORKER_QUEUES=-critical
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

이 값들을 `config.env`에 넣되, 아래 표에서 사용하는 프로필과 그 설정만 남긴 다음 `npm start`를 실행하세요. `npm start`와 `npm run update`는 `config.env`로 Compose를 실행하므로 둘 다 오버레이와 그 프로필을 유지합니다. `COMPOSE_PROFILES`에는 사용하는 프로필을 모두 나열합니다. 함께 제공되는 ClamAV를 쓴다면 `COMPOSE_PROFILES=clamav,worker`입니다. 두 명령은 `docker-compose.override.yml`도 유지합니다. Compose는 `COMPOSE_FILE`이 설정되지 않았을 때만 이 파일을 스스로 읽으므로, 두 명령이 `COMPOSE_FILE`에 지정된 파일들 뒤에 이 파일을 추가합니다.

| 프로필 | 추가되는 구성 | 일치하는 `config.env` 설정 |
| --- | --- | --- |
| `worker` | `app` 대신 백그라운드 작업을 실행하는 워커(`WORKER_REPLICAS`, 기본값 `2`). | `app`이 API/UI/수집만 처리하도록 `DISABLE_QUEUE_WORKERS=true`를 설정합니다. |
| `critical-worker` | 온콜 호출과 에스컬레이션, 프로브의 결과, 텔레메트리 모니터의 평가, 새 인시던트의 후속 작업만 맡는 워커로, 텔레메트리가 몰려도 느려지지 않습니다(`CRITICAL_WORKER_REPLICAS`, 기본값 `2`). | `app`과 `worker`가 그 큐를 이 워커에 맡기도록 `WORKER_QUEUES=-critical`을 설정합니다. |
| `telemetry-writer` | 고정 크기 ClickHouse 팬인 쓰기 계층(`TELEMETRY_WRITER_REPLICAS`, 기본값 `2`). | `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`를 설정합니다. |
| `pgbouncer` | 내부 포트 `6432`의 PgBouncer 트랜잭션 커넥션 풀러. | `DATABASE_HOST=pgbouncer`와 `DATABASE_PORT=6432`를 설정합니다. |

`config.env`가 실행되지 않을 계층에 일을 넘기고 있으면 `npm start`는 무엇이든 시작하기 전에 멈추고 무엇을 추가해야 하는지 알려 줍니다. `worker` 서비스 없이 `DISABLE_QUEUE_WORKERS=true`를 설정하면 큐를 처리할 곳이 없어 알림이 하나도 보내지지 않고 예약된 작업도 실행되지 않으며, `critical-worker` 서비스 없이 `WORKER_QUEUES=-critical`을 설정하면 온콜 호출을 처리할 곳이 없습니다. 이 서버의 PostgreSQL에서 작업을 가져가는 워커처럼 계층이 다른 서버에서 실행된다면 `config.env`에 `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`처럼 지정하세요.

`worker` 컨테이너는 큐 워커만 시작하고(`APP_ROLE=worker`), `telemetry-writer` 컨테이너는 텔레메트리 엔드포인트만 시작합니다(`APP_ROLE=telemetry-writer`). 둘 다 API, UI, 문서를 제공하지 않으며 gRPC를 통한 OTLP나 MQTT도 수신하지 않습니다. 둘 중 하나가 API, UI, 문서도 시작하게 하려면 `config.env`에 `WORKER_APP_ROLE=all` 또는 `TELEMETRY_WRITER_APP_ROLE=all`을 설정하세요. `critical-worker` 컨테이너는 `config.env`의 `WORKER_QUEUES`가 다른 컨테이너에 무엇을 주든 크리티컬 큐의 워커만 시작합니다(`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`).

오버레이를 쓰면 위의 메모리 제한 섹션에서 설명한 대로 `npm start`가 메모리 제한을 서버에 맞추고, 각 `worker`, `critical-worker`, `telemetry-writer`를 위해 메모리의 일부를 남겨 둡니다.

`config.env`에서 `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE`와 Valkey의 메모리로 데이터 저장소 제한을 직접 세밀하게 조정할 수도 있습니다. 이 오버레이에서 Valkey의 메모리는 `VALKEY_MAX_MEMORY`가 아니라 `SCALE_VALKEY_MAX_MEMORY`(비어 있으면 `4gb`)입니다.

`pgbouncer` 프로필을 쓰면 PostgreSQL에는 PgBouncer의 풀이 여는 연결만 보입니다. 그 수는 최대 `PGBOUNCER_DEFAULT_POOL_SIZE`(기본값 200)이며, `PGBOUNCER_MAX_DB_CONNECTIONS`로 상한이 정해집니다. 연결이 모두 사용 중이면 SQL 문은 PgBouncer에서 기다리다가 `PGBOUNCER_QUERY_WAIT_TIMEOUT`(30초)이 지나면 거부됩니다. **상태 > 용량**은 PgBouncer의 풀을 읽습니다. SQL 문이 풀에서 1초를 기다렸거나, 1초 간격으로 두 번 읽었을 때 모두 SQL 문이 기다리고 있으면 **PostgreSQL 연결**이 한도에 가깝다고 표시되고 마스터 관리자에게 이메일이 갑니다. 기다리는 것 없이 가득 찬 풀은 정상입니다. `config.env`에서 `PGBOUNCER_DEFAULT_POOL_SIZE`를 `PGBOUNCER_MAX_DB_CONNECTIONS`(기본값 450)와 `POSTGRES_MAX_CONNECTIONS`(기본값 500) 범위 안에서 올리고, 더 필요하면 이 둘도 올린 다음 `npm start`를 실행하세요. 또는 PostgreSQL에 CPU를 더 주어 각 SQL 문이 연결을 붙잡는 시간을 줄이세요. 풀의 연결 말고도 PostgreSQL에는 백그라운드 작업을 실행하는 서버마다 하나씩, 새 작업을 알려 주는 연결이 있습니다.

`npm start`와 `npm run update`를 거쳐도 오버레이와 그 프로필이 계속 켜져 있게 하려면 `config.env`에 설정하세요. `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`과, 실행하는 프로필을 담은 `COMPOSE_PROFILES`(예: `worker,pgbouncer`)입니다. `config.example.env`에는 오버레이가 읽는 모든 설정이 나와 있습니다.

서버에 이 오버레이가 필요한지 알려면 **Admin Dashboard → OneUptime 상태 → 용량**을 여세요. **용량 계획**은 서버에 부족한 것이 있는지 알려 줍니다. 한도에 거의 도달했거나 텔레메트리가 거부되는 경우입니다. 부족한 것이 있으면 `config.env`가 이미 지정한 파일과 프로필에 합친 `medium` 프로필의 단계를 실행하는 `config.env` 줄과, 그다음 `npm start`를 출력합니다.

## OneUptime의 데이터를 전용 디스크에 두기

PostgreSQL, ClickHouse, Valkey, ClamAV는 데이터를 Docker 볼륨에, 곧 Docker의 데이터 루트 아래에 보관합니다. 옮기지 않았다면 `/var/lib/docker`입니다. 대부분의 클라우드 서버에서는 데이터용으로 더 큰 디스크를 붙여도 이 위치가 작은 시스템 디스크에 있으므로, OneUptime이 시스템 디스크를 채우고 큰 디스크는 비어 있게 됩니다. `npm start`는 더 큰 디스크가 마운트되어 있는데 Docker의 데이터 루트가 100 GB 미만인 디스크에 있으면 경고하고, `npm start`와 `npm run doctor`는 그 디스크의 여유 공간이 5분의 1 미만이면 경고합니다. Docker가 데이터를 어디에 보관하는지, 그 디스크에 공간이 얼마나 있는지 보려면:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

아래 단계는 Docker의 데이터 루트를, 그리고 그와 함께 OneUptime의 데이터를 `/data`에 마운트된 디스크로 옮깁니다. 그 자리에 여러분 디스크의 마운트 지점을 넣으세요. OneUptime은 첫 단계부터 다시 시작될 때까지 멈춰 있으며, 데이터가 많을수록 복사가 오래 걸립니다. Docker가 containerd 이미지 저장소를 쓴다면 이미지는 시스템 디스크의 `/var/lib/containerd`에 남지만, OneUptime의 데이터는 그대로 옮겨집니다. 새 서버에서는 복사할 것이 없습니다. 처음 `npm start`를 실행하기 전에 세 번째 단계대로 `data-root`를 설정한 다음 `sudo systemctl restart docker`를 실행하세요.

:::steps
### OneUptime과 Docker 멈추기

`oneuptime` 폴더에서:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Docker의 데이터를 디스크로 복사

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync`는 각 파일의 소유자와 권한을 유지합니다. 서버에 없다면 먼저 설치하세요. 예전 데이터 루트는 OneUptime이 새 데이터 루트에서 실행될 때까지 이름만 바뀐 채 남아 있습니다.

### Docker가 새 디스크를 가리키게 하기

`/etc/docker/daemon.json`에 `data-root`를 설정하세요. 파일이 없다면 다음 내용으로 만드세요:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

파일이 있다면 중괄호 안에 `data-root` 줄을 추가하고, 그 줄과 앞 줄 사이에 쉼표를 넣으세요.

### Docker와 OneUptime 시작

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

두 번째 명령은 `/data/docker`를 출력합니다. Docker나 OneUptime이 시작되지 않으면 원래대로 되돌리세요. `sudo systemctl stop docker docker.socket`을 실행하고, `/etc/docker/daemon.json`에서 `data-root` 줄을 빼고, `sudo mv /var/lib/docker.old /var/lib/docker`와 `sudo systemctl start docker`를 실행한 다음 `npm start`를 실행하세요.

### 예전 사본 삭제

OneUptime에 모니터, 인시던트, 텔레메트리가 예전처럼 표시되면:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### 디스크 늘리기

Docker가 데이터를 보관하는 디스크가 가득 차면, 클라우드 서버에서는 OneUptime이 실행되는 동안 그 자리에서 디스크를 늘릴 수 있습니다. 클라우드 제공업체의 콘솔에서 디스크를 키운 다음, 서버에서 파티션과 파일 시스템을 늘리세요. 어떤 파티션과 파일 시스템인지 보려면:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

`/dev/nvme0n1`의 파티션 1에 있는 ext4 파일 시스템이라면:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

XFS라면 대신 `sudo xfs_growfs`와 마운트 지점으로 파일 시스템을 늘리세요(예: `sudo xfs_growfs /`). 파티션이 없는 디스크는 파일 시스템만 늘리면 됩니다. LVM이라면 파티션을 늘린 다음 물리 볼륨을, 그리고 파일 시스템과 함께 논리 볼륨을 늘리세요(예: `sudo pvresize /dev/sda2`와 `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`). `growpart`는 `cloud-guest-utils` 패키지에 들어 있습니다(RHEL 기반 시스템에서는 `cloud-utils-growpart`).

## 일상 작업 실행하기

OneUptime이 설치된 폴더의 `./oneuptime`은 Docker Compose 설치의 일상 작업을 실행합니다. 각 작업은 이 설치의 Compose 프로젝트에만 적용되며, 어떤 명령도 서버에 있는 다른 것의 컨테이너, 이미지, 볼륨을 멈추거나 제거하지 않습니다.

```bash
./oneuptime start              # start OneUptime with config.env
./oneuptime stop               # stop it, and keep its data
./oneuptime restart worker     # restart one service
./oneuptime status             # its containers, then what needs attention
./oneuptime logs app           # the last 100 lines of the app's log
./oneuptime logs app -f        # and follow it
./oneuptime doctor             # check the installation
./oneuptime update             # update to the latest release
./oneuptime backup             # back up its data
./oneuptime help               # every command
```

`logs`, `ps`, `stop`, `restart`는 Docker만 있으면 되므로 Node.js나 npm이 없는 서버에서도 작동합니다. 나머지 명령은 `npm start`, `npm run update` 등과 같은 스크립트를 npm 없이 Node.js로 실행합니다. 단, `upgrade`는 `npm run upgrade`처럼 npm이 필요합니다. npm 스크립트도 계속 작동합니다. `npm run logs`에는 `npm run logs -- app`처럼 `--` 뒤에 서비스를 주세요. npm은 `--services=app`이 앞으로 작동하지 않을 것이라고 경고합니다. `./oneuptime doctor`로 doctor를 실행하면 그 수정 방법에는 `./oneuptime` 명령이 나옵니다.

### 주소, HTTPS, 제품 바꾸기

설치 프로그램은 사람들이 OneUptime을 여는 주소, HTTPS로 연결하는 방법, 실행할 제품을 묻지만 새 서버에서만 묻습니다. `./oneuptime configure`는 이미 있는 설치에서 같은 질문을 합니다. 각 질문은 `config.env`의 현재 값을 보여 주며, Enter를 누르면 그 값을 유지합니다. 바꾼 설정만 바꾼 다음 그 설정으로 OneUptime을 시작합니다. Docker Compose는 설정이 바뀐 컨테이너만 다시 만듭니다.

```bash
./oneuptime configure
```

스크립트에서처럼 질문 없이 답을 주려면:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https`는 `http`, `letsencrypt`, `proxy`(직접 운영하는 리버스 프록시) 중 하나를 받습니다. `--products`는 `everything`, `monitoring-and-status-pages`, `incident-response` 중 하나를 받습니다. OneUptime을 시작하지 않고 `config.env`만 바꾸려면 `--no-restart`를 추가하세요.

설정 하나를 읽거나 바꾼 다음 그 설정으로 OneUptime을 시작하려면:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set`은 그 설정을 읽는 서비스를 알려 주며, `./oneuptime start`가 그 서비스를 새 설정으로 다시 만듭니다. OneUptime의 어느 부분도 읽지 않는 이름은 거부하고, 의도했을 법한 설정의 이름을 알려 줍니다.

### 서버가 부팅될 때 OneUptime 시작하기

```bash
./oneuptime enable-boot
```

이렇게 하면 서버가 부팅될 때 systemd가 Docker를 시작합니다. 그러면 Docker가 OneUptime의 컨테이너를 다시 시작합니다.

## OneUptime 업데이트

먼저 백업한 다음 실행합니다.

```bash
git checkout release
npm run update
```

`npm run update`는 `config.example.env`의 새 설정을 `config.env`에 추가하며(직접 넣은 값은 그대로 남습니다), 새 이미지를 받아 새 릴리스를 시작합니다. `npm start`처럼 마지막에 다음을 출력합니다: **OneUptime is up!**

새 설정은 `config.env`의 끝, 릴리스 이름을 적은 줄 아래에 각각 그것을 설명하는 `config.example.env`의 주석과 함께 들어가며, `npm run update`가 그 이름을 출력합니다. 더 이상 어느 릴리스도 읽지 않는 설정은 그 자리에 그대로 남습니다. `npm run update`가 그 이름을 알려 주므로 그 줄을 지울 수 있습니다.

새 릴리스가 시작하는 동안 실행 중인 릴리스가 계속 서비스합니다. 먼저 새 릴리스의 데이터베이스 마이그레이션이 별도의 컨테이너에서 실행됩니다. 대부분은 몇 초면 끝나지만, 큰 테이블에 인덱스를 만들거나 잠금을 기다리는 마이그레이션은 수십 분이 걸릴 수도 있습니다. 끝날 때까지 기다리세요. 도중에 멈추면 마이그레이션이 롤백되고, 다음 `npm start` 때 다시 실행됩니다. 그런 다음 새 앱이 이전 앱 옆에서 시작하고, 준비되면 이어받습니다. 그 사이 Docker가 `ingress`를 교체하는 약 2초 동안 OneUptime이 응답하지 않습니다. 새 앱이 준비되지 않으면 이전 앱이 계속 서비스하고, `npm run update`는 멈추며 새 앱의 마지막 로그 줄과 함께 그 이유를 알려 줍니다.

Docker는 이전 앱에 멈출 시간으로 1분을 줍니다. 앱은 이 시간 동안 실행 중인 백그라운드 작업을 마치고 가지고 있는 데이터를 저장합니다. 그 1분이 거의 끝날 때까지 실행 중인 작업은 중단되고, 몇 분 뒤 큐가 그 작업을 다시 시작합니다.

두 번째 앱에는 약 1분 동안 512 MB의 여유 메모리가 필요합니다. 그보다 적으면 `npm start`가 그렇다고 알려 주고, 이전 앱이 먼저 멈추며, 새 앱이 준비될 때까지 OneUptime이 응답하지 않습니다. 이때 마이그레이션은 새 앱이 시작할 때 실행되며, Docker는 20분을 줍니다. 그보다 오래 걸리면 `npm run update`가 `dependency failed to start`로 멈추고, `npm run doctor`가 아직 실행 중인 마이그레이션의 이름을 알려 줍니다. 끝나면 `npm start`를 실행해 나머지를 시작하세요.

`npm run update`는 이미지를 받기 전에 Docker가 이미지를 두는 디스크에 새 이미지를 위한 공간이 있는지 확인합니다. 지금 실행 중인 OneUptime 이미지가 차지하는 만큼에 데이터베이스를 위한 2 GB를 더한 정도입니다. 공간이 부족하면 아무것도 바꾸기 전에 멈추고 얼마나 비워야 하는지 알려 줍니다. `ONEUPTIME_SKIP_DISK_CHECK=true npm run update`는 그래도 업데이트합니다. 새 릴리스가 실행되면 어떤 컨테이너도 쓰지 않는 이전 릴리스의 이미지를 삭제하므로, 업데이트할 때마다 디스크가 차 가지 않습니다. 삭제하는 것은 태그가 없어진 OneUptime의 이미지와 이 설치가 실행했던 이미지뿐이며, 컨테이너가 쓰는 이미지나 볼륨은 절대 삭제하지 않습니다. 태그가 있는 이미지는 멈춰 둔 스테이징 사본처럼 서버의 다른 설치가 아직 필요로 할 수 있는 동안 남겨 두고, 더 이상 필요하지 않을 때 그것을 삭제하는 `docker image rm`과 함께 그 이름을 알려 줍니다. 이미지를 남겨 두려면 `npm run update -- --keep-old-images`를 실행하거나 `config.env`에 `ONEUPTIME_KEEP_OLD_IMAGES=true`를 설정하세요. `npm run cleanup`은 실행할 때마다 그 이미지를 삭제합니다.

`npm run update`는 `npm start`처럼 무엇이든 바꾸기 전에 이미지를 받는 데 필요한 것도 확인합니다. 이 서버가 프록시를 거쳐 밖으로 나가는데 Docker 데몬에는 프록시가 없으면 경고하고, Docker Compose가 거부하는 `IMAGE_REGISTRY`에서는 멈춥니다. `ONEUPTIME_SKIP_PREFLIGHT=true npm run update`는 이 확인을 건너뜁니다. 이미지를 받지 못하면 Docker가 그 이유를 알려 주고, `npm run update`는 지금 어떤 상태인지 알려 줍니다. 실행되던 릴리스는 그대로 실행되고, 이 폴더의 파일과 `config.env`는 이미 새 릴리스의 것입니다. Docker가 이미지를 받을 수 있게 되면 `npm run update`를 다시 실행하십시오.

`npm run update`는 무엇이든 바꾸기 전에 `npm run backup`을 실행할지 묻습니다. Enterprise Edition의 백업이 설정되어 있고 예약된 백업이 켜져 있으면, 새 릴리스에 실행할 데이터베이스 마이그레이션이 있을 때 대신 실행 중인 앱이 PostgreSQL을 백업하게 하고 그 백업을 기다립니다. 백업이 실패하면 업데이트는 그 오류와 함께 멈추고 아무것도 바꾸지 않습니다. `npm run backup`이 매일 밤 예약되어 있고 cron 작업처럼 터미널에서 답할 사람이 없으면, 새 릴리스에 실행할 마이그레이션이 없는 경우를 빼고 먼저 `npm run backup`을 실행합니다. `ONEUPTIME_SKIP_BACKUP=true npm run update`는 백업을 전혀 하지 않으며, `SKIP_PRE_UPGRADE_BACKUP=true npm run update`는 Enterprise Edition의 백업을 하지 않습니다.

`npm run upgrade`는 이 모든 것을 하고, 그 이상도 합니다. `npm run doctor`가 고칠 것을 찾으면 무엇이든 바꾸기 전에 멈추고, 끝난 뒤에는 무엇이 생기고 사라졌는지 알려 줍니다. [명령 하나로 업그레이드하기](/docs/installation/upgrading#명령-하나로-업그레이드하기)를 참고하세요.

새 메이저 버전으로 옮길 때(예: 13에서 14로)는 더 많은 작업이 필요할 수 있습니다. 시작하기 전에 [OneUptime 업그레이드](/docs/installation/upgrading)를 읽으세요.

`config.env`의 `APP_TAG=release`는 항상 Community Edition의 최신 릴리스를 받습니다. 한 버전에 머무르려면 `APP_TAG`를 그 번호(예: `14.0.22`)로 설정하세요. Enterprise Edition의 태그는 `enterprise-release`와 `enterprise-14.0.22`입니다.

대신 안정 채널을 따르려면 `APP_TAG=stable`(Enterprise Edition은 `enterprise-stable`)을 설정하고 `npm run update`를 실행하세요. 그러면 이 폴더는 `stable` 브랜치를 따르며, 이 브랜치에는 수정 릴리스 없이 일주일 동안 나와 있던 릴리스 중 가장 새로운 릴리스가 있습니다. 자세한 내용은 [릴리스 채널](/docs/installation/upgrading#릴리스-채널)을 참고하세요.

한 릴리스로 옮겨 그 릴리스에 머무르려면 `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`를 실행하세요. 그 릴리스의 파일을 체크아웃하고 `APP_TAG`를 그 릴리스로 설정하므로, 릴리스의 이미지가 그 릴리스 자신의 파일과 함께 실행됩니다. 업데이트가 메이저 버전을 건너뛰게 되면 `npm run update`는 아무것도 바꾸기 전에 멈추고, 메이저 버전마다 차례로 이 명령을 출력합니다.

인터넷에 접근할 수 없는 서버에서는 `npm run update`가 GitHub와 Docker Hub에 닿는 머신에서 `air-gap.sh`가 저장한 번들에서 릴리스를 가져옵니다. `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update`는 `docker compose pull` 없이 번들을 확인하고, 그 이미지를 불러오고, 파일을 그 릴리스로 옮깁니다. `npm run update`가 GitHub에 닿을 수 없고 번들도 없으면 그렇다고 알리고 아무것도 바꾸지 않습니다. `config.env`의 `IMAGE_REGISTRY`는 Docker Hub 대신 자체 레지스트리에서 모든 이미지를 받습니다. [인터넷 없이 Docker Compose 사용하기](/docs/installation/air-gapped#docker-compose)를 참고하세요.

나중 릴리스가 의도적으로 바꾼 기본값을 아직 그대로 가진 설정은 여러분이 정한 값이 아닙니다. `npm run update`는 새 기본값을 설정하거나, 새 기본값이 OneUptime의 동작을 바꾸는 경우에는 무엇이 바뀌었는지 알려 줍니다. 그 목록은 [기본값이 바뀐 설정](/docs/installation/upgrading#기본값이-바뀐-설정)에 있습니다. `config.env`의 `ONEUPTIME_KEEP_OLD_DEFAULTS`에 지정한 설정은 그대로 유지됩니다.

`npm run update`는 무엇이든 백업하거나 이미지를 받기 전에, 실행 중인 릴리스와 옮겨 갈 릴리스 사이의 호환되지 않는 변경 사항을 각 릴리스 노트가 붙인 제목으로 나열하고, 터미널에서는 계속할지 묻습니다. [릴리스 사이의 호환되지 않는 변경 사항](/docs/installation/upgrading#릴리스-사이의-호환되지-않는-변경-사항)을 참고하세요.

### PostgreSQL을 더 새로운 메이저 버전으로 옮기기

새 설치는 PostgreSQL 17을 실행합니다. PostgreSQL이 처음 시작하기 전에 `npm start`가 `config.env`에 `POSTGRES_VERSION=17`을 설정하기 때문입니다. 그 전에 만든 모든 설치처럼 `config.env`에 `POSTGRES_VERSION`이 없는 설치는 PostgreSQL 15를 실행하며, PostgreSQL 15는 2027년 11월 11일에 지원이 종료됩니다. OneUptime 상태는 그날의 여섯 달 전부터 경고합니다. PostgreSQL은 다른 메이저 버전이 만든 데이터로는 시작하지 않으므로 새 이미지만으로는 부족합니다. 데이터는 덤프와 복원으로 옮기며, `npm run upgrade-postgres`가 이를 해 줍니다. 먼저 백업한 다음 `oneuptime` 폴더에서 실행하세요:

```bash
npm run backup
npm run upgrade-postgres
```

이 명령은 OneUptime을 멈추고, PostgreSQL 15로 데이터베이스를 백업 폴더에 덤프하고, 새 볼륨 `oneuptime_postgres-17`에서 PostgreSQL 17을 시작해 그 덤프를 복원한 뒤, 양쪽에서 모든 테이블의 행 수를 셉니다. 행 수가 일치하면 `config.env`에 `POSTGRES_VERSION=17`과 `POSTGRES_VOLUME=postgres-17`을 설정하고 PostgreSQL 17에서 OneUptime을 시작합니다. 어느 단계가 실패하면 새 볼륨을 제거하고 PostgreSQL 15와 `oneuptime_postgres` 볼륨에서 OneUptime을 다시 시작하며, 이 볼륨에는 데이터가 전과 같이 남아 있습니다.

- 실행되는 동안, 곧 덤프와 복원에 걸리는 시간만큼 OneUptime이 중단됩니다.
- 디스크에 덤프와 데이터베이스의 두 번째 사본을 위한 공간이 있어야 합니다.
- Docker Hub에 닿을 수 없는 서버에서는 먼저 `docker load`로 `postgres:17` 이미지를 불러오세요.
- 직접 운영하는 PostgreSQL(`DATABASE_HOST`)이라면 아무것도 바꾸지 않습니다. 공급자가 설명하는 대로 직접 업그레이드하세요.
- 독립 실행 빠른 시작에는 `npm run upgrade-postgres`가 없습니다. `compose.quickstart.yml`은 PostgreSQL 15를 실행합니다.

`oneuptime_postgres` 볼륨과 덤프는 남습니다. PostgreSQL 17에서 OneUptime이 잘 동작하면 `docker volume rm oneuptime_postgres`로 볼륨을 제거하세요. 옮긴 뒤에 `npm run rollback`이나 `ONEUPTIME_UPDATE_TO`로 `POSTGRES_VERSION` 이전의 릴리스로 되돌아가려 하면 아무것도 바꾸지 않고 멈춥니다. 그 릴리스는 그 뒤에 쓴 내용이 없는 이전 볼륨에서 PostgreSQL 15를 시작할 것이기 때문입니다.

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

`npm run upgrade-postgres` 후에는 PostgreSQL의 데이터가 `oneuptime_postgres-17` 볼륨에 있으며, `oneuptime_postgres`는 제거할 때까지 옮기기 전의 데이터를 보관합니다.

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

새 파일은 `.env`가 생략한 모든 설정에 바뀐 기본값도 함께 가져오며, `npm run update`처럼 먼저 경고하지는 않습니다. 바뀐 기본값은 [기본값이 바뀐 설정](/docs/installation/upgrading#기본값이-바뀐-설정)에 나와 있습니다. `.env`가 빠른 시작을 TLS를 통해 자체 PostgreSQL에 연결하도록 지정한다면, 18.4.0 다음 릴리스부터 OneUptime은 데이터베이스의 인증서를 확인하며(`DATABASE_SSL_REJECT_UNAUTHORIZED`가 `true`), 확인을 통과하지 못하면 연결하지 않습니다. 업데이트하기 전에, 공개 CA가 서명한 인증서가 아니라면 인증서에 서명한 CA를 `.env`의 `DATABASE_SSL_CA`에 넣으세요. 또는 그곳에 `DATABASE_SSL_REJECT_UNAUTHORIZED=false`를 설정하면 이전처럼 확인하지 않고 연결합니다.

새 릴리스의 데이터베이스 마이그레이션은 앱이 시작할 때 실행됩니다. `up -d`는 마이그레이션을 최대 20분까지 기다리며, 앱이 준비되면 `ingress`, `probe-1`, `global-runner`를 시작합니다. `docker compose -f compose.quickstart.yml logs app`이 아직 `Still applying`을 표시하는데 `dependency failed to start`로 멈추면, 마이그레이션이 끝나기를 기다린 다음 `docker compose -f compose.quickstart.yml up -d`를 다시 실행하세요.

18.7까지의 빠른 시작은 Valkey를 실행했고, 큐에 있는 작업과 아직 아무도 답하지 않은 워크플로 승인을 거기에 보관했습니다. 새 릴리스에는 Valkey가 필요 없습니다. 그런 릴리스에서 업데이트하면 이전 Valkey에 아직 남은 것을 새 릴리스가 스스로 넘겨받고, `up -d`는 이를 위해 그 컨테이너를 계속 실행해 둡니다. 한 시간 뒤에 컨테이너를 제거하세요:

```bash
docker compose -f compose.quickstart.yml rm --stop --force valkey
```

그래도 빠른 시작에서 Valkey를 실행하려면 `.env`에 `COMPOSE_PROFILES=ha`와 `VALKEY_HOST=valkey`를 설정하고, ClamAV도 실행한다면 `COMPOSE_PROFILES=clamav,ha`로 설정하세요. 이 Valkey는 디스크에 아무것도 보관하지 않으므로 다시 시작되면 요청 제한 카운터가 처음부터 다시 셉니다. `valkey` 볼륨에 유지하려면 그곳에 `VALKEY_APPEND_ONLY=yes`도 설정하세요. 함께 제공되는 ClamAV는 `.env`에 `COMPOSE_PROFILES=clamav`가 있을 때만 시작되며, `CLAMAV_HOST=clamav`도 있으면 OneUptime이 업로드된 파일을 이 ClamAV로 검사합니다.

새 파일은 옆의 `certs` 폴더를 ingress에, `TRUSTED_CA_CERTIFICATES_FILE`이 가리키는 파일을 앱, ingress, 프로브, 글로벌 Runner, doctor에도 전체 설치와 같은 방식으로 마운트합니다. 따라서 직접 준비한 인증서와 자체 인증 기관을 `.env`에서 쓸 수 있습니다. `certs` 폴더가 없으면 Docker가 빈 폴더를 만듭니다. `.env`에 이미 `TRUSTED_CA_CERTIFICATES_FILE`을 설정해 두었다면(이전에는 어떤 컨테이너에도 전달되지 않았습니다), 업데이트하기 전에 그 파일을 제자리에 두세요. 파일이 없는 동안 `up -d`는 어떤 컨테이너도 교체하기 전에 Docker의 `bind source path does not exist`로 멈춥니다.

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

잘못된 점을 심각한 것부터 나열하고 각 줄에 정확한 해결 방법을 보여 주며, 마지막에 **Everything looks right.** 또는 고칠 항목의 수를 표시합니다. 모든 컨테이너를 확인하고 실행 중이 아닌 컨테이너의 마지막 로그 줄을 보여 주며, `config.env`, `HOST`가 이 서버에 닿는지, 앞단의 프록시가 호스트 이름과 `X-Forwarded-Proto`를 그대로 전달하는지, `PROVISION_SSL`이 켜져 있을 때의 인증서, 남은 디스크 공간도 확인합니다. 또한 OneUptime에 스스로 보는 상태를 묻습니다. PostgreSQL, ClickHouse, Valkey, 마이그레이션, 큐, 받았다가 잃어버린 텔레메트리와 지난 하루 동안 수신하지 못한 시간, 디스크의 버퍼나 Valkey의 메모리가 거의 가득 차서 지금 거부하는 텔레메트리, PostgreSQL, ClickHouse, Valkey의 시계가 자신의 시계와 맞는지, 버전, 그리고 이메일과 프로브 같은 서버 설정 단계입니다. 실행하지 못한 OneUptime의 확인은 절대 통과로 세지 않습니다. 시간 초과된 쿼리처럼 자체 읽기에 실패한 확인은 이유와 함께 ! 표시가 붙으며, 실행하지 못한 확인이 하나라도 있으면 doctor는 **Everything looks right.** 대신 서버의 확인 중 몇 개가 아무것도 찾지 못했고 몇 개가 실행되지 못했는지로 끝납니다. 이런 확인에는 각각 몇 초가 주어지므로 OneUptime은 doctor가 기다리는 10초 안에 응답합니다. 연결은 받지만 제때 응답하지 않는 데이터베이스는 너무 느리다고 ✗ 표시가 붙고, 시간이 다 된 확인은 실행하지 못한 확인으로 ! 표시가 붙습니다. 데이터베이스가 멈춰 응답이 없을 때처럼 OneUptime이 doctor에 전혀 응답하지 않으면 그것도 앱의 로그를 보여 주는 명령과 함께 ✗로 표시됩니다. • 표시된 줄은 알아 두면 좋은 정보일 뿐 문제가 아니며 개수에도 들어가지 않습니다. 이 서버에서 꺼져 있는 제품과 그것을 어디서 정했는지, 그리고 필요한 데이터베이스가 응답하지 않아 실행하지 못한 확인입니다. OneUptime이 모르는 이름이 `SERVER_PRODUCTS`에 있으면 살펴볼 만한 것으로 ! 표시가 붙습니다. `npm start`도 같은 확인으로 끝나며 확인이 필요한 것만 알려 줍니다. doctor는 Docker가 부팅할 때 시작되지 않아 재부팅 후 OneUptime이 다시 올라오지 않을 서버에 대해서도 경고하며, 이를 알 수 없는 서버에는 • 표시를 붙입니다.

Docker Compose가 컨테이너를 시작하지 못했거나 OneUptime이 제때 응답하지 않아 시작이 실패하면, `npm start`는 멈추기 전에 doctor를 실행합니다. 화면에 마지막으로 남는 것은 무엇이 잘못되었는지와 그 해결 방법입니다. 그래도 오류로 끝나므로 `npm start`를 실행하는 스크립트도 멈춥니다. `npm run update`는 `npm start`로 끝나므로 업데이트도 마찬가지입니다.

OneUptime이 준비되지 않았으면 doctor는 앱의 컨테이너 안에서 앱이 스스로 보는 상태를 물으므로, 답이 ingress에 좌우되지 않습니다. 앱이 실행 중이 아니면 대신 각 데이터베이스를 그 자신의 컨테이너에서 확인합니다. PostgreSQL이 `config.env`의 `DATABASE_PASSWORD`를 받아들이는지와 받아들이지 않으면 그 이유, Valkey가 응답하는지와 얼마나 차 있는지, ClickHouse가 응답하는지입니다.

남은 디스크 공간은 Docker가 이미지를 보관하는 곳과, 각 데이터베이스의 컨테이너 안에서 그 볼륨이 있는 디스크에서 확인하므로, 다른 디스크에 있는 볼륨과 Docker Desktop의 가상 머신도 확인됩니다. 디스크가 거의 가득 차면 해결 방법은 `npm run cleanup`입니다. 어떤 컨테이너도 쓰지 않는 이전 OneUptime 릴리스의 이미지를 삭제하며, 볼륨은 절대 삭제하지 않습니다.

지금 실행 중인 서비스도 밤사이 멈췄다가 다시 시작되었을 수 있습니다. 지난 24시간 안에 다시 시작된 컨테이너가 있으면 doctor는 몇 번 다시 시작되었는지, 마지막으로 언제 시작되었는지, 마지막 실행이 어떻게 끝났는지를 그 직전 1분 동안 출력한 줄과 함께 알려 줍니다. 메모리가 부족해 강제 종료되었다면 그 메모리 크기를 정하는 `config.env`의 설정을 알려 줍니다. 컨테이너 메모리 제한의 90%를 넘게 쓰는 서비스도 강제 종료되기 전에 살펴볼 만한 것으로 표시됩니다.

OneUptime 자체 서비스인 앱, 프로브, Runner, ingress는 모두 한 릴리스를 실행해야 합니다. `npm run pull` 이전 이미지에 남은 프로브나, 한 서비스에 별도 이미지를 주는 `docker-compose.override.yml`처럼 그렇지 않은 경우에는, doctor가 각 서비스가 실행하는 이미지, 릴리스, 이미지 ID를 나열하고 `npm start`로 바로잡히는지 알려 줍니다. Docker Compose가 그중 하나를 지금 실행 중인 이미지와 다른 이미지로 시작하게 될 때도 알려 줍니다. 시작한 뒤에 받은 이미지이거나, `config.env`의 다른 `APP_TAG`인 경우입니다.

각 서비스의 최근 오류도 서비스 이름과 함께 보려면 다음을 실행하세요.

```bash
npm run doctor -- --logs
```

지난 1시간의 오류를 각각 시각과 함께 보여 줍니다. 더 이전까지 보려면 `--since 6h`나 `--since 2d`처럼 기간을, 또는 `--since 2026-12-01`처럼 날짜를 추가하세요. OneUptime에서 참조를 알려 주는 오류 메시지는 그 참조를 찾는 명령을 참조가 채워진 채로 알려 줍니다. 이 명령은 참조가 들어 있는 줄을 그 서비스가 바로 앞뒤에 남긴 줄과 함께 출력하며, `--since`로 달리 지정하지 않으면 지난 24시간에서 찾습니다:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

doctor가 안전하게 할 수 있는 수정을 직접 하게 하려면 `--fix`와 함께 실행하세요:

```bash
npm run doctor -- --fix
```

먼저 `npm start`처럼 `config.env`를 고칩니다. 아직 `config.example.env`의 자리 표시자로 남아 있는 키나 데이터 저장소 비밀번호에 고유한 임의 값을 넣습니다. 기존 파일은 `config.env.bak-<date>-<time>`으로 보관하고 새 파일은 통째로 쓰거나 아예 쓰지 않으므로, 디스크가 가득 차도 반쯤 쓰인 파일이 남지 않습니다. 확인을 마친 뒤에는 할 수 있는 다른 수정을 명령과 함께 하나씩 알려 주고, 여러분이 예라고 답할 때만 수정합니다:

- 멈췄거나 컨테이너가 없는 서비스를 시작합니다.
- `config.env`에서 바꾼 값을 쓰는 서비스를 다시 만듭니다.
- 함께 제공되는 프로브가 ingress가 게시되지 않은 포트를 호출하면 프로브가 ingress를 가리키게 합니다.
- 디스크가 거의 가득 차면 어떤 컨테이너도 쓰지 않는 이전 OneUptime 버전의 이미지를 삭제합니다.

스크립트에서는 `npm run doctor -- --fix --yes`가 묻지 않고 모두 수정합니다. `--fix`는 `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL`, `SERVER_PRODUCTS`를 절대 바꾸지 않고, 볼륨이나 데이터를 절대 제거하지 않으며, 마이그레이션을 실행하거나 건너뛰거나 되돌리지 않고, OneUptime을 이전 버전으로 옮기지 않으며, 저사양 RAM 프로필로 바꾸거나 그 프로필에서 벗어나지 않습니다. 이런 것들은 어떻게 할지 알려 줍니다.

✗ 표시된 항목을 고쳐야 하면 종료 코드 `1`로 끝나므로 스크립트에서도 실행할 수 있습니다. Admin Dashboard는 OneUptime이 스스로 보는 상태를 **OneUptime 상태** 맨 위에 보여 주고, Kubernetes에서는 `HelmChart/Public/diagnose.sh`가 이를 출력한 뒤 사람들이 여는 주소와 그 인증서도 확인합니다. OneUptime이 로그에 쓰는 각 줄은 쓰인 시각(UTC)과 로그 수준으로 시작합니다. 요청에 응답하는 동안 쓰인 줄에는 그 요청의 참조도 들어 있습니다. 요청이 실패한 사람에게 오류 메시지가 보여 주는 바로 그 참조입니다. 로그에서 그 참조를 검색하면 그 요청의 모든 줄을 찾을 수 있습니다.

### 스크립트에서 읽기

스크립트, 예약된 확인, 지원 티켓을 위해 doctor는 실행 결과를 하나의 JSON 문서로 출력하며, 이 옵션 없이 실행했을 때와 같은 종료 코드로 끝납니다:

```bash
npm run --silent doctor -- --json
```

`--silent`는 npm 자체가 출력하는 첫 줄들을 출력에서 뺍니다. 문서는 `oneuptime` 폴더의 `Scripts/Install/DoctorReport.schema.json`을 따릅니다:

| 필드 | 담고 있는 것 |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, Kubernetes의 `diagnose.sh`라면 `diagnose-sh`, 독립 실행 빠른 시작의 doctor라면 `quickstart-doctor`입니다. |
| `version` | OneUptime이 실행 중이라고 알린 버전이며, 응답하지 않았다면 `null`입니다. |
| `checkedAt` | doctor가 실행된 시각(UTC)입니다. |
| `target` | 확인한 대상입니다. `kind`(`docker-compose`, `docker-compose-quickstart` 또는 `kubernetes`)와 함께 폴더와 `HOST`, 또는 컨텍스트, 네임스페이스, 릴리스, 호스트가 들어 있습니다. |
| `findings` | 각 발견 사항입니다. `id`, `level`(`fix`, `warn`, `note` 또는 `ok`), `source`(OneUptime이 스스로 찾은 것은 `server`, doctor 자체의 확인은 `host`), `component`, `title`, `fix`(또는 `null`), `details`가 들어 있습니다. |
| `skipped` | 실행하지 못한 각 확인과 그 이유입니다. `id`, `source`, `component`, `title`, `fix`가 들어 있습니다. |
| `summary` | doctor가 마지막에 출력하는 줄입니다. |
| `exitCode` | `0`, `1` 또는 `2`: 종료 코드입니다. |

`disk-low`나 `setup-email` 같은 각 발견 사항의 `id`는 문구가 어떻게 바뀌든 버전이 바뀌어도 그대로이므로, `title`이 아니라 이 값으로 비교하세요. OneUptime 자체의 발견 사항은 OneUptime이 준 id를 그대로 유지합니다. `schemaVersion`이 `1`인 동안에는 필드와 id가 추가될 수 있지만, 이름이 바뀌거나 삭제되는 것은 없습니다.

문제가 있을 때만 메일을 보내야 하는 cron 작업이라면:

```bash
npm run --silent doctor -- --quiet
```

모두 정상이면 아무것도 출력하지 않고, 그렇지 않으면 확인이 필요한 것을 심각한 것부터 각각의 해결 방법과 함께 출력합니다. `--fix`는 수정마다 먼저 묻기 때문에 `--json`이나 `--quiet`와 함께 실행되지 않으며, 두 옵션이 출력하지 않는 보고서를 아카이브에 담는 `--bundle`과도 함께 실행되지 않습니다. Kubernetes에서는 `diagnose.sh --json`과 `diagnose.sh --quiet`가 같은 일을 하며, 독립 실행 빠른 시작에서는 그 doctor가 같은 일을 합니다. 이때 Docker Compose가 터미널을 주지 않도록 `-T`를 붙입니다: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## OneUptime 바깥에서 지켜보기

OneUptime은 이메일, 프로브, 데이터베이스가 실패하면 마스터 관리자에게 알리지만, 그 알림은 OneUptime 안에서 나갑니다. 서버가 멈추거나 PostgreSQL, Valkey, 백그라운드 워커가 멈추면 그 안의 어떤 것도 누구에게도 알릴 수 없습니다. 그러니 다른 곳에서도 지켜보세요. OneUptime Cloud, 두 번째 OneUptime, 또는 어떤 업타임 서비스에서든 지켜볼 수 있습니다.

### 하트비트 보내기

하트비트는 OneUptime이 정상인 동안, 곧 PostgreSQL, ClickHouse, Valkey가 응답하고 서버가 백그라운드 작업을 처리하는 동안 1분마다 보내는 요청입니다. 이 중 하나라도 멈추면 요청도 멈추고, 요청을 지켜보는 쪽이 이를 알게 됩니다.

1. OneUptime Cloud나 다른 OneUptime에서 [수신 요청 모니터를 만드세요](/docs/monitor/incoming-request-monitor#수신-요청-모니터-만들기). [핑이 멈추면 알리기](/docs/monitor/incoming-request-monitor#10분-동안-하트비트가-없으면-오프라인으로-표시데드맨-스위치)처럼 요청이 들어오지 않으면 오프라인이 되는 모니터입니다. 그 하트비트 URL을 복사하세요.
2. `config.env`에 URL을 넣으세요:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. `npm start`를 실행하세요.

독립 실행 빠른 시작에서는 같은 줄을 `compose.quickstart.yml` 옆의 `.env` 파일에 넣고 `docker compose -f compose.quickstart.yml up -d`를 다시 실행하세요.

각 요청은 서버가 실행하는 OneUptime 버전을 담은 POST이며, 그 밖에는 아무것도 담지 않습니다. Admin Dashboard의 **OneUptime 상태** 맨 위에 마지막 요청을 보낸 시각과 URL의 응답이 표시됩니다. `SELF_HEARTBEAT_URL`이 비어 있으면 OneUptime은 요청을 보내지 않습니다.

모니터의 프로젝트가 [모든 요청에 시크릿을 요구](/docs/monitor/incoming-request-monitor#모든-요청에-시크릿-요구하기)하거나 다른 서비스가 Bearer 토큰을 요구하면, 그 시크릿도 설정하세요:

```bash title="config.env"
SELF_HEARTBEAT_SECRET=YOUR_SECRET
```

그러면 각 요청이 시크릿을 `Authorization: Bearer`로 담아 보내며, 다른 주소로는 보내지 않습니다. 시크릿이 없거나 잘못되면 그런 프로젝트는 `401`로 응답하고, **OneUptime 상태**에 그 사실이 표시됩니다.

### 주소 확인

`https://<HOST>/status/health`는 **OneUptime 상태**에 고쳐야 할 것이 없는 동안 `200`으로, 고쳐야 할 것이 있거나 OneUptime이 판단할 수 없는 동안 `503`으로 응답합니다. 로그인이 필요 없으므로 `ok`, `degraded`, `unknown` 이상은 알려 주지 않습니다. HTTP 모니터가 이 주소를 가리키게 하세요. 한 번에 한 부분씩 지켜보려면:

| 주소 | `200`으로 응답하는 조건 |
| --- | --- |
| `/status/health` | **OneUptime 상태**에 고쳐야 할 것이 없습니다. |
| `/status/ready` | 앱이 준비되었고 PostgreSQL에 연결됩니다. |
| `/status/database` | PostgreSQL이 응답합니다. |
| `/status/global-cache` | Valkey가 응답하거나 OneUptime이 Valkey 없이 실행됩니다. |
| `/status/analytics-database` | ClickHouse가 응답합니다. |

주소는 서버가 응답하는 동안에만 응답합니다. 서버 전체가 멈추면 하트비트가 끊기는 것만이 이를 알려 줍니다. 둘 다 사용하세요.

OneUptime의 백그라운드 작업은 5분마다 OneUptime이 스스로 보는 상태를 확인하고, 찾은 것을 90일 동안 보관합니다. **OneUptime 상태**는 마지막 확인 결과를 각 문제가 언제부터 있었는지, 지난 24시간 동안 무엇이 해결되었는지와 함께 보여 주며, 그 기록 페이지는 지난 30일을 보여 줍니다. 각 문제가 언제 시작되어 언제 해결되었는지, 그리고 날마다 고칠 것을 찾지 못한 확인의 비율입니다. 기록에는 서버에서 바뀐 것도 표시됩니다. 시작된 각 `app` 또는 `worker` 프로세스와 그 버전, 각 버전 변경, 각 마이그레이션 실행, 그리고 서버 설정의 각 저장과 그 설정의 이름, 저장한 사람이며, 값은 절대 표시하지 않습니다. 버전 변경, 설정 변경, 마이그레이션 실행 후 2시간 안에 시작된 문제는 그것과 함께 표시됩니다. 마지막 확인이 15분보다 오래되었으면 두 페이지 모두 그렇게 알려 줍니다. `app` 서비스, 또는 확장 오버레이의 `worker` 서비스가 실행 중인지 확인하세요. 페이지의 다시 확인, `npm run doctor`, `diagnose.sh`는 언제나 즉시 확인합니다.

앱은 시작할 때 다시 시작하는 대신 PostgreSQL이 응답할 때까지 기다립니다. ClickHouse와, 사용하는 경우 Valkey의 응답은 몇 초만 기다리고, 그 뒤에는 없이 시작합니다. 모니터, 인시던트, 온콜 호출은 계속되고, 응답하지 않는 것은 `/status/ready`와 **OneUptime 상태**에서 알 수 있습니다. 다시 시도할 때마다 무엇을 기다리는지, 그 이유와 확인할 항목을 로그에 기록합니다. doctor도 같은 원인을 보여 줍니다:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

그 줄이 가리키는 것을 고친 다음 `npm start`를 실행하세요. 일정 시간이 지나면 앱이 멈추게 하려면 `config.env`의 `DATASTORE_BOOT_WAIT_TIMEOUT_MS`를 그 시간(밀리초)으로 설정하세요.

앱의 코드가 처리하지 못한 오류(panic)는 그 오류가 일어난 요청이나 작업을 끝내지만, 앱은 계속 실행됩니다. 요청에는 오류가 응답되고, 작업은 실패한 다른 작업처럼 다시 시도됩니다. 큐의 작업을 가져오는 부분처럼 앱에 없어서는 안 될 부분이 끝났을 때만, 앱은 최대 10초 동안 할 수 있는 일을 마치고 코드 1로 종료하며, Docker가 앱을 다시 시작합니다. 로그에는 오류가 코드의 어디에서 일어났는지 알려 주는 `panicked at` 줄이 있습니다. `npm run doctor -- --logs`가 이 줄을 보여 줍니다.

## 문제 해결

먼저 `npm run doctor`를 실행하세요. 아래 문제 대부분을 해결 방법과 함께 알려 줍니다.

GitHub 이슈나 [oneuptime.com/support](https://oneuptime.com/support)에서 도움을 요청할 때는 `npm run doctor -- --bundle`이 `oneuptime` 폴더에 쓰는 아카이브 하나, `oneuptime-support-<host>-<UTC time>.tar.gz`를 첨부하세요. 여기에는 doctor가 알려 주는 내용, `docker compose ps`, `docker inspect`에서 가져온 각 컨테이너의 상태, 각 서비스 로그의 마지막 1,000줄, 각 시크릿 값을 `[redacted]`로 바꾼 `config.env`, 그리고 OneUptime, Docker, 이미지의 버전이 담기며, OneUptime이 응답하면 OneUptime 자체의 지원 번들과 검사 결과도 담깁니다. 이 아카이브는 OneUptime이 중단된 동안에도 만들어지고, 여러분만 읽을 수 있으며, 어디로도 전송되지 않습니다. 직접 첨부하는 것입니다. 그래도 로그에는 사용자와 그들이 모니터링하는 대상이 나올 수 있으므로, 공유하기 전에 읽어 보세요.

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
이렇게 끝나면 `npm start`가 doctor를 실행하고, 찾은 것을 메시지 아래에 출력합니다. 준비되지 않은 서비스, 그 로그의 마지막 줄, 해결 방법입니다. 다시 실행하려면 `oneuptime` 폴더에서:

```bash
npm run doctor
```

`npm start`를 마무리하는 검사가 OneUptime이 응답하기 전에 포기했습니다. 이미지를 내려받고 데이터베이스를 만드는 첫 시작은 검사가 기다리는 시간보다 오래 걸릴 수 있습니다. 데이터베이스 마이그레이션이 실행되는 업그레이드도 마찬가지입니다. 앱의 로그는 실행 중인 마이그레이션을 알려 주며, 오래 걸리는 동안에는 30초마다 알리고, 잠금을 기다리는지도 알려 줍니다. OneUptime을 다시 시작하면 진행 중인 마이그레이션이 롤백되고 다음 시작 때 다시 실행되므로, 끝날 때까지 기다리세요. 무엇이 실행 중인지 보고 로그를 읽으세요:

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

주문이 실패하면 앱은 `CoreSSL:EnsurePrimaryHostCertificate`로 시작하는 오류를 기록하며, 같은 줄에 Let's Encrypt 자체의 이유와 해야 할 일이 이어집니다:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details ingress 포트를 옮긴 뒤 함께 제공되는 프로브가 연결 끊김으로 표시됨
Admin Dashboard는 **설정 > 모든 프로젝트와 공유 > 글로벌 프로브**에서 프로브를 보여 줍니다. 프로브는 `GLOBAL_PROBE_1_ONEUPTIME_URL`로 OneUptime에 접근하며, 기본값은 `http://localhost`(포트 80)입니다. 이 값이 `localhost`를 가리키는 동안에는 `npm start`가 ingress의 포트로 옮겨 줍니다. 다른 주소로 설정했거나 Docker CLI로 OneUptime을 시작했다면, 이 값을 ingress의 새 포트(예: `http://localhost:8080`)로 설정한 뒤 OneUptime을 다시 시작하세요.
:::

:::details OneUptime 상태에 PostgreSQL 쿼리가 잠금을 기다린다고 표시됨
**OneUptime 상태**는 잠금을 30초 넘게 기다린 쿼리 수를 세고, 그 잠금을 쥔 세션을 프로세스 ID, 애플리케이션, 사용자, 주소, 상태와 함께 알려 줍니다. 예를 들면 `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`입니다. 이런 대기가 다섯 건이면 고쳐야 할 것이고, 5분 넘게 기다린 대기가 하나라도 있으면 살펴볼 만한 것입니다. OneUptime 자체의 권고 잠금(advisory lock)을 기다리는 것은 절대 세지 않습니다. 다른 복제본이 마이그레이션을 실행하는 동안 한 복제본이 그 잠금을 기다리고, 프로젝트 한도를 지키는 쓰기는 의도적으로 차례대로 처리되기 때문입니다.

흔한 원인은 `BEGIN` 뒤에 열어 둔 `psql`처럼 트랜잭션 안에 남겨진 세션입니다. 발견 사항이 알려 주는 프로세스 ID로 그 세션을 종료하세요. 열려 있던 트랜잭션은 롤백됩니다:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

마이그레이션을 실행하는 세션은 절대 종료하지 마세요. 잠금을 쥔 세션이 OneUptime의 마이그레이션을 실행 중이면 발견 사항이 그렇게 알려 주며, 마이그레이션이 끝나면 쿼리는 계속 진행됩니다.
:::

:::details OneUptime 상태에 PostgreSQL 트랜잭션이 몇 시간째 열려 있다고 표시됨
OneUptime 자체 세션은 트랜잭션을 오래 열어 둘 수 없습니다. 하지만 데이터베이스의 다른 클라이언트는 그럴 수 있습니다. `BEGIN` 뒤에 열어 둔 `psql`, 오래 걸리는 `pg_dump`, 보고 도구, 아무도 커밋하지 않은 준비된 트랜잭션, 대기 서버나 소비자가 뒤처진 복제 슬롯입니다. 이런 트랜잭션이 아직 볼 수 있는 행은 vacuum이 제거할 수 없으므로, 테이블과 인덱스가 커지고 쿼리가 느려집니다.

**OneUptime 상태**는 트랜잭션을 1시간 넘게 열어 둔 것을 알려 줍니다. 프로세스 ID, 애플리케이션, 사용자, 주소, 상태와 함께 세션을, gid와 함께 준비된 트랜잭션을, 또는 복제 슬롯을 알려 줍니다. 6시간이 지나거나 vacuum을 트랜잭션 ID 1억 개 넘게 붙잡으면 고쳐야 할 것이 됩니다. `npm run backup`의 `pg_dump` 같은 백업이나 복원은 그렇다고 표시됩니다. 멈춘 것이 아니라면 끝날 때까지 기다리세요. OneUptime 마이그레이션을 실행하는 세션은 절대 종료하지 마세요.

발견 사항이 알려 주는 프로세스 ID로 세션을 종료하세요. 열려 있던 트랜잭션은 롤백됩니다:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

OneUptime 상태는 죽은 행이 백만 개를 넘고 살아 있는 행의 5분의 1을 넘는데 vacuum이 하루 동안 정리하지 않은 테이블도 알려 줍니다. vacuum을 붙잡는 것이 없어지면 발견 사항이 알려 주는 테이블을 vacuum하세요:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

다시 일어나면 PostgreSQL과 그 테이블에 autovacuum이 켜져 있는지 확인하세요.
:::

:::details OneUptime 상태에 PostgreSQL, ClickHouse 또는 Valkey가 응답하지 않는다고 표시됨
**OneUptime 상태**는 그 이유를 오류의 첫 줄과 함께 알려 줍니다. 연결 거부, 호스트 이름 확인 실패, TLS 실패, 인증 실패, 데이터베이스 없음, 데이터 저장소가 허용하는 클라이언트 수 초과, 아직 시작 중, 디스크에 쓸 수 없음 중 하나입니다. 해결 방법은 바꿔야 할 `config.env`의 설정(예: 잘못된 PostgreSQL 비밀번호라면 `DATABASE_PASSWORD`)과 그다음 실행할 `npm start`를 알려 줍니다. 오류에 들어 있는 비밀번호나 연결 문자열은 절대 표시되지 않습니다.

OneUptime의 쿼리가 실패하는 동안에도 PostgreSQL은 응답할 수 있습니다. OneUptime 자체 풀의 모든 연결이 느리거나 막힌 쿼리에 붙잡혀 있어, 각 쿼리가 연결을 기다리다 실패하는 경우입니다. 그러면 OneUptime 상태가 풀 밖에서 자체 연결 하나를 열고, PostgreSQL은 응답하지만 풀이 가득 찼다고 알려 줍니다. PostgreSQL 잠금 대기와 긴 트랜잭션 항목이 방해하는 세션을 알려 주므로 그 세션부터 종료하세요. 확인이 시작될 때와 끝날 때 모두 풀이 가득 차 있고 쿼리가 기다리고 있었다면, 쿼리가 아직 처리되고 있더라도 살펴볼 만한 것입니다.

각 컨테이너의 풀은 `DATABASE_MAX_OPEN_CONNECTIONS`개의 연결을 가지며, 기본값은 50입니다. OneUptime에 더 필요하면 모든 컨테이너의 풀이 들어갈 여유를 두고 PostgreSQL의 `max_connections`(`POSTGRES_MAX_CONNECTIONS`, 기본값 500) 범위 안에서 `config.env`의 이 값을 올린 다음 `npm start`를 실행하세요.
:::

:::details PostgreSQL의 디스크가 차고 있음
함께 제공되는 PostgreSQL은 데이터를 서버 자체 디스크의 `postgres` 볼륨에 보관하며, 이 디스크는 ClickHouse 디스크 확인이 이미 지켜보고 있습니다. PostgreSQL에 전용 디스크가 있다면 `config.env`에 `POSTGRES_VOLUME_SIZE_BYTES`를 그 크기(`500G`, `500Gi` 또는 바이트)로 설정하고 `npm start`를 실행하세요. 그러면 **OneUptime 상태**가 모든 데이터베이스와 WAL을 포함해 디스크가 얼마나 찼는지 알려 주며, 80% 사용부터 살펴볼 만한 것, 90%부터 고쳐야 할 것으로 표시하고, **상태 > 용량**도 마스터 관리자에게 이메일을 보냅니다. 디스크를 늘리면 다시 설정하세요.

아무것도 쓰지 않는 복제 슬롯(제거된 대기 서버, 멈춘 백업 도구나 변경 데이터 캡처 도구)은 마지막으로 쓰인 이후의 모든 WAL 세그먼트를 보관합니다. OneUptime 상태는 1 GB를 넘게 보관하는 슬롯을 그 슬롯을 삭제하는 명령과 함께 알려 줍니다. 더 이상 아무것도 필요로 하지 않을 때만 삭제하세요:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

디스크가 가득 차서 PostgreSQL이 쓰기를 거부하면, OneUptime 상태는 크기 설정 여부와 관계없이 마지막 거부 후 10분 동안 그렇게 알려 주며, PostgreSQL이 더 이상 응답하지 않으면 디스크 때문에 멈췄다고 알려 줍니다.
:::

:::details 한 서비스의 DEBUG 줄이 필요함
Admin Dashboard에서 **OneUptime 상태 > 진단 로그**를 열고 한 서비스의 로그 수준을 올리세요. 앱, 워커(크리티컬 워커도 함께), 텔레메트리 라이터, 글로벌 프로브 또는 글로벌 Runner입니다. 수준과 기간을 고르세요. 15분, 1시간 또는 4시간입니다. 아무것도 다시 시작되지 않으므로 디버깅하는 상황이 그대로 유지됩니다. 앱, 워커, 텔레메트리 라이터는 10초 안에 그 수준으로 로그를 남기고, 함께 제공되는 프로브와 글로벌 Runner는 다음 체크인부터, 1분 안에 그렇게 합니다. 각 서비스는 시간이 다 되거나 **지금 LOG_LEVEL로 되돌리기**를 선택하면 스스로 `LOG_LEVEL`로 돌아갑니다. **상태 로그**에는 누가 어떤 수준을 올렸는지, 언제 되돌아갔는지 기록됩니다. DEBUG 줄에는 민감한 데이터가 들어 있을 수 있으므로 필요한 동안만 수준을 올리세요.

한 서비스를 자체 수준으로 유지하려면 `config.env`에 그 변수를 설정하고 `npm start`를 실행하세요. `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` 또는 `GLOBAL_RUNNER_LOG_LEVEL`이고, `docker-compose.scale.yml`을 쓴다면 `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL`, `TELEMETRY_WRITER_LOG_LEVEL`입니다. 비어 있으면 각각 `LOG_LEVEL`을 따릅니다.
:::

:::details 오류 메시지에 참조가 표시됨
`1a2b3c4d` 같은 참조는 실패한 요청 ID의 앞부분이며, 그 요청에 대한 OneUptime의 응답은 `X-Request-Id` 헤더에 전체 ID를 담습니다. ingress와 앱은 모두 그 요청의 줄에 ID를 기록합니다. ingress는 접근 로그 줄 끝에 `req=`와 ID로, 앱은 요청에 응답하는 동안 쓰는 각 줄의 시각과 수준 뒤에 `[ref 1a2b3c4d]`로 기록합니다. 실패한 요청에 대해서는 앱이 어떤 요청이었고 무엇이 잘못되었는지 알려 주는 줄도 기록하므로, 두 로그에서 참조를 검색하면 무엇이 왜 실패했는지 알 수 있습니다:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i 1a2b3c4d
```

`LOG_FORMAT=json`이면 앱의 각 줄은 `reference` 필드에 참조를, `requestId`에 전체 ID를 담습니다.

OneUptime 앞단의 프록시는 `X-Request-Id`로 자체 ID를 보내, 프록시의 로그에도 같은 요청이 기록되게 할 수 있습니다. OneUptime은 16진수 여덟 자리로 시작하고 그 뒤에 글자, 숫자, 점, 대시, 밑줄, 콜론이 최대 120자까지 이어지는 ID(예: UUID)는 그대로 쓰고, 그 밖의 ID는 자체 ID로 바꿉니다.
:::

## 다음 단계

:::cards
- [서버 설정 마치기](/docs/installation/self-hosting-guide#서버-설정-마치기): 이메일, 그다음 SMS와 전화, 각각 테스트와 함께.
- [빠른 시작](/docs/introduction/quickstart): 첫 모니터, 첫 온콜 정책, 첫 상태 페이지.
- [OneUptime 업그레이드](/docs/installation/upgrading): 메이저 버전마다 필요한 작업입니다.
- [자체 호스팅 아키텍처](/docs/self-hosted/architecture): 구성 요소가 어떻게 맞물리는지 설명합니다.
:::
