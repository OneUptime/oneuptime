# Docker 에이전트

OneUptime Docker 에이전트는 Docker 호스트에서 실행하는 컨테이너 하나입니다. 호스트의 모든 컨테이너의 통계와 로그 파일을 읽어 OneUptime으로 보내며, OneUptime에서는 호스트가 컨테이너, 메트릭, 로그와 함께 나타납니다. 두 번째 컨테이너인 Docker AI 에이전트는 OneUptime AI가 호스트를 조사할 수 있게 합니다. [Docker 모니터](/docs/monitor/docker-monitor)는 에이전트가 보낸 데이터를 기준으로 경고를 보냅니다.

:::cards
- [에이전트 설치](#에이전트-설치): `docker run` 또는 Docker Compose로 컨테이너 두 개.
- [에이전트가 수집하는 것](#에이전트가-수집하는-것): 모든 컨테이너의 메트릭과 로그.
- [컨테이너 로그에는 json-file이 필요](#컨테이너-로그에는-json-file-로그-드라이버가-필요): 컨테이너의 로그 드라이버 확인 및 전환.
- [문제 해결](#문제-해결): 재시작 루프, 누락된 메트릭, 누락된 로그.
:::

## 작동 방식

에이전트는 OneUptime 구성이 내장된 OpenTelemetry Collector입니다. Docker 소켓을 통해 30초마다 각 컨테이너의 통계를 읽습니다. 컨테이너의 로그 파일을 추적하고 제공한 수집 키로 모든 것을 OTLP를 통해 OneUptime URL에 보냅니다.

```mermaid title="Docker 호스트의 두 컨테이너"
flowchart TB
    containers["내 컨테이너"] -->|"통계와<br/>로그 파일"| agent["Docker 에이전트"]
    agent -->|"HTTPS를 통한 OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"인시던트나 경고를<br/>조사"| ai["Docker AI 에이전트"]
    ai -->|"읽기 전용<br/>docker 명령"| containers
```

호스트는 첫 데이터와 함께 `DOCKER_HOST_NAME`에 지정한 이름으로 스스로 등록됩니다. AI 에이전트는 선택 사항입니다. 빼도 Collector는 똑같이 작동합니다.

## 시작하기 전에

- Docker Engine 20.10 이상과 호스트의 root 권한: 에이전트는 `/var/run/docker.sock`을 읽습니다.
- Docker Compose로 설치한다면 Docker Compose v2(`docker compose` 명령).
- 수집 키. **프로젝트 설정 → 텔레메트리 및 APM → 수집 키**에서 만들고 값을 복사합니다.
- 호스트에서 OneUptime URL로 나가는 HTTPS.
- 컨테이너 로그를 위해서는 Docker의 기본값인 Docker `json-file` 로그 드라이버를 사용하는 컨테이너. [컨테이너 로그에는 json-file 로그 드라이버가 필요](#컨테이너-로그에는-json-file-로그-드라이버가-필요)를 참조하세요.

## 에이전트 설치

:::steps
### 에이전트 시작

`YOUR_ONEUPTIME_URL`을 OneUptime URL로, `YOUR_TELEMETRY_INGESTION_TOKEN`을 수집 키로, `my-docker-host`를 이 호스트의 이름(예: `prod-docker-01`)으로 바꾸세요. 호스트는 OneUptime에 이 이름으로 나타나므로 바꾸지 마세요. 새 이름은 새 호스트로 등록됩니다.

:::tabs
@tab Docker CLI
```bash
docker run -d \
  --name oneuptime-docker-agent \
  --user 0:0 \
  --restart unless-stopped \
  --memory 640m \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  -v /var/lib/docker/containers:/var/lib/docker/containers:ro \
  -e ONEUPTIME_URL="YOUR_ONEUPTIME_URL" \
  -e ONEUPTIME_INGESTION_KEY="YOUR_TELEMETRY_INGESTION_TOKEN" \
  -e DOCKER_HOST_NAME="my-docker-host" \
  oneuptime/docker-agent:release
```

그런 다음 같은 값으로 그 옆에서 [AI 에이전트](#ai-에이전트)를 시작하세요. **AI 조사는 기본적으로 켜져 있습니다.** OneUptime AI가 이 호스트의 인시던트나 경고를 조사하는 동안 AI 에이전트를 통해 읽기 전용 `docker` 명령을 실행하며, 수정을 허용하지 않는 한 아무것도 변경하지 않습니다. AI 조사 없이 설치하려면 이 명령을 건너뛰세요.

```bash
docker run -d \
  --name oneuptime-docker-ai-agent \
  --user 0:0 \
  --restart unless-stopped \
  --read-only --tmpfs /tmp \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  -e ONEUPTIME_URL="YOUR_ONEUPTIME_URL" \
  -e ONEUPTIME_INGESTION_KEY="YOUR_TELEMETRY_INGESTION_TOKEN" \
  -e ONEUPTIME_AI_AGENT_RESOURCE_TYPE=docker \
  -e DOCKER_HOST_NAME="my-docker-host" \
  oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}
```
@tab Docker Compose
이 내용을 호스트의 폴더에 `docker-compose.yml`로 저장하세요. 두 번째 서비스가 [AI 에이전트](#ai-에이전트)입니다. AI 조사 없이 Collector를 실행하려면 빼세요.

```yaml title="docker-compose.yml"
services:
  oneuptime-docker-agent:
    image: oneuptime/docker-agent:release
    container_name: oneuptime-docker-agent
    user: "0:0"
    mem_limit: 640m
    restart: unless-stopped
    depends_on:
      oneuptime-docker-agent-config-check:
        condition: service_completed_successfully
    volumes:
      - /var/run/docker.sock:/var/run/docker.sock:ro
      - /var/lib/docker/containers:/var/lib/docker/containers:ro
    environment: &collector-environment
      - ONEUPTIME_URL=YOUR_ONEUPTIME_URL
      - ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
      - DOCKER_HOST_NAME=my-docker-host
      # Log operators of your own. Their values go into .env.
      - ONEUPTIME_LOG_OPERATOR_1
      - ONEUPTIME_LOG_OPERATOR_2
      - ONEUPTIME_LOG_OPERATOR_3
      - ONEUPTIME_LOG_OPERATOR_4
      - ONEUPTIME_LOG_OPERATOR_5
    logging:
      driver: json-file
      options:
        max-size: "10m"
        max-file: "3"
  oneuptime-docker-ai-agent:
    image: oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}
    container_name: oneuptime-docker-ai-agent
    user: "0:0"
    restart: unless-stopped
    read_only: true
    tmpfs:
      - /tmp
    volumes:
      - /var/run/docker.sock:/var/run/docker.sock:ro
    environment:
      - ONEUPTIME_URL=YOUR_ONEUPTIME_URL
      - ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
      - ONEUPTIME_AI_AGENT_RESOURCE_TYPE=docker
      - DOCKER_HOST_NAME=my-docker-host
  # Checks the configuration, with your log operators, before the agent starts.
  oneuptime-docker-agent-config-check:
    image: oneuptime/docker-agent:release
    container_name: oneuptime-docker-agent-config-check
    command: ["validate", "--config=/etc/otelcol-contrib/config.yaml"]
    environment: *collector-environment
    restart: "no"
```

그 폴더에서 시작하세요:

```bash
docker compose up -d
```
:::

### 에이전트가 실행 중인지 확인

```bash
docker ps --filter name=oneuptime-docker-agent
docker logs -f oneuptime-docker-agent
```

Collector가 시작되면 로그에 이 줄이 표시되어야 합니다:

```text
Everything is ready. Begin running and processing data.
```

### OneUptime에서 호스트 찾기

**제품 → 인프라 → Docker → 모든 호스트**를 엽니다. 1분 정도 안에 호스트가 `DOCKER_HOST_NAME`으로 컨테이너, 메트릭, 로그와 함께 나타납니다. AI 에이전트는 호스트의 **AI 에이전트** 페이지와 **개요** 하단에 연결됨으로 표시됩니다. 호스트의 **토폴로지** 페이지는 Compose 프로젝트와 컨테이너를 하나의 지도로 그립니다. [토폴로지](/docs/telemetry/topology#리소스별-지도-열기)를 참고하세요.
:::

## 환경 변수

| 변수 | 필수 | 설명 |
| --- | --- | --- |
| `ONEUPTIME_URL` | 예 | OneUptime URL(예: `https://oneuptime.com` 또는 자체 호스팅 인스턴스). 인스턴스가 HTTP 전용이면 `http://`와 해당 포트를 사용하세요. |
| `ONEUPTIME_INGESTION_KEY` | 예 | **프로젝트 설정 → 텔레메트리 및 APM → 수집 키**의 수집 키. |
| `DOCKER_HOST_NAME` | 아니요 | OneUptime에서의 호스트 이름. 기본값은 `docker-host`이므로 호스트마다 고유한 이름을 주세요. |
| `DOCKER_API_VERSION` | 아니요 | 에이전트가 사용하는 Docker Engine API 버전. 기본값은 비어 있으며, 이때 에이전트가 데몬과 버전을 협상하므로 Docker Engine 20.10 이상이면 모두 작동합니다. 버전을 고정할 때만 설정하세요([문제 해결](#문제-해결) 참조). |
| `ONEUPTIME_LOG_OPERATOR_1`~`ONEUPTIME_LOG_OPERATOR_5` | 아니요 | 에이전트가 읽지 못하는 로그 형식을 위해 직접 만든 Collector 오퍼레이터로, 하나씩 JSON으로 씁니다. [자체 로그 형식 읽기](#자체-로그-형식-읽기)를 참고하세요. |

값을 바꾸려면 에이전트를 제거하고 명령을 다시 실행하거나(Docker CLI), `docker-compose.yml`을 편집하고 `docker compose up -d`를 실행하세요(Docker Compose).

## 에이전트가 수집하는 것

| 데이터 | 내용 |
| --- | --- |
| 컨테이너 메트릭 | 컨테이너별, 30초마다: CPU(사용량, 백분율, 스로틀링), 메모리(사용량, 한도, 백분율), 네트워크 및 블록 I/O, 가동 시간, 재시작 및 프로세스 수. |
| 컨테이너 로그 | 모든 컨테이너의 stdout과 stderr. `json-file` 로그 파일에서 읽습니다. |

각 컨테이너의 메트릭과 로그는 컨테이너 이름을 딴 서비스 아래에 기록됩니다. 각 로그 줄은 `[ERROR]`, `level=warn`, `{"level":"info"}`처럼 줄에 적힌 레벨에서 심각도를 얻으며, 예외의 트레이스백은 `ERROR`로 간주됩니다. 레벨이 없는 줄은 stdout에서는 `INFO`이고, 프로그램이 모든 레벨의 진단 메시지를 쓰는 stderr에서는 심각도가 없습니다. 공백이나 닫는 괄호로 시작하는 줄은 앞 줄에 합쳐지므로 스택 트레이스는 레코드 하나로 도착합니다. 에이전트 자체의 로그는 제외됩니다.

[Docker 모니터](/docs/monitor/docker-monitor#수집되는-메트릭)에 모든 메트릭과 그 의미가 나와 있습니다.

## 호스트 페이지가 보여 주는 것

호스트 페이지는 모든 컨테이너를 같은 규칙으로 판단하므로 개요, 컨테이너 목록, 컨테이너 자체 페이지의 내용이 항상 일치합니다.

- **개요**: 연결 상태 옆에 호스트 상태를, **확인 필요**에는 고장 났거나 확인이 필요한 컨테이너를 가장 급한 것부터 이유와 함께 보여 줍니다. 재시작 정책이 15분 동안 3번 넘게 재시작한 컨테이너는 재시작 루프입니다. 재시작했거나, 메모리를 85% 넘게 쓰거나, 10분 이상 실행된 뒤 보고가 중단된 컨테이너는 확인이 필요합니다.
- **컨테이너**: 각 컨테이너의 상태를 같은 말과 색으로 이유와 함께 보여 주며, 지난 15분 동안의 재시작 횟수와 마지막으로 시작한 시점도 보여 줍니다. 중지된 컨테이너는 마지막 측정 후 15분 동안 목록에 남습니다. 10분 이상 실행된 컨테이너는 **보고 중단됨**, 끝난 작업이나 일회성 실행은 회색의 **보고 없음**입니다.
- 컨테이너 자체 페이지: 확인이 필요한 부분, CPU, 메모리, 재시작 횟수, 열린 항목, 한 번에 켤 수 있는 컨테이너 경고, 에이전트가 보고하는 내용을 보여 줍니다.

에이전트는 실행 중인 컨테이너만 읽으므로, 에이전트가 시작될 때 이미 중지되어 있던 컨테이너, 종료 코드, 상태 검사의 판정은 표시되지 않습니다.

## 컨테이너 로그에는 json-file 로그 드라이버가 필요

에이전트는 Docker의 `json-file` 로그 드라이버가 쓰는 파일인 `/var/lib/docker/containers/*/*-json.log`를 추적합니다. 다른 드라이버를 사용하는 컨테이너는 읽을 파일을 남기지 않습니다. `local`은 바이너리 파일을 쓰고, `journald`, `syslog`, `fluentd`, `gelf`는 로그를 다른 곳으로 보냅니다. 그런 컨테이너의 메트릭은 도착하지만 로그는 도착하지 않습니다.

컨테이너의 로그 드라이버와 데몬의 기본값을 확인하세요:

```bash
docker inspect <container> --format '{{.HostConfig.LogConfig.Type}}'
docker info --format '{{.LoggingDriver}}'
```

Compose 서비스를 로테이션이 있는 `json-file`로 전환하세요:

```yaml
services:
  my-app:
    image: my-app:latest
    logging:
      driver: "json-file"
      options:
        max-size: "100m"
        max-file: "5"
```

또는 `/etc/docker/daemon.json`에서 이후에 만드는 모든 컨테이너의 기본값으로 만드세요:

```json title="/etc/docker/daemon.json"
{
  "log-driver": "json-file",
  "log-opts": {
    "max-size": "100m",
    "max-file": "5"
  }
}
```

그런 다음 Docker를 다시 시작하고 컨테이너를 다시 만드세요. 컨테이너는 만들어질 때의 로그 드라이버를 유지하므로 다시 시작하는 것만으로는 충분하지 않습니다.

## 자체 로그 형식 읽기

에이전트는 대부분의 프로그램이 쓰는 형식의 레벨을 읽습니다. 사내 형식처럼 에이전트가 읽지 못하는 형식에는 직접 만든 Collector 오퍼레이터를 최대 다섯 개까지 줄 수 있으며, 각각 JSON으로 `ONEUPTIME_LOG_OPERATOR_1`~`ONEUPTIME_LOG_OPERATOR_5`에 넣습니다. 이 오퍼레이터는 에이전트가 컨테이너와 스트림을 읽은 뒤, 줄의 레벨을 읽기 전에 모든 컨테이너 로그 줄에 대해 실행됩니다. 줄의 레벨을 정하려면 `attributes.severity_text`에 에이전트가 읽는 단어(예: `ERROR`, `warn`, `critical`)로 쓰고, 줄을 에이전트의 첫 단계인 `severity-router`로 넘기세요. `severity_parser`처럼 심각도를 직접 정하는 오퍼레이터는 덮어쓰입니다: 에이전트는 직접 만든 오퍼레이터가 실행된 뒤 모든 줄의 레벨을 읽습니다.

`<<E>> payment failed`처럼 문자가 곧 레벨인 줄의 경우:

```bash
export ONEUPTIME_LOG_OPERATOR_1='{"type":"regex_parser","id":"inhouse-level","if":"body matches \"^<<[DIWEF]>> \"","regex":"^<<(?P<severity_text>[DIWEF])>> "}'
```

Collector는 만들 수 없는 오퍼레이터가 있으면 시작하지 않으므로, 에이전트가 실행하기 전에 검사하세요:

- `install.sh`를 이 변수들을 설정한 채 실행하면, 지금 실행 중인 에이전트를 건드리기 전에 Collector 자체의 `validate`로 검사합니다. Collector가 거부하면 스크립트는 Collector의 메시지와 함께 멈추고, 에이전트는 계속 실행됩니다.
- Docker Compose에서는 `docker-compose.yml` 옆의 `.env`에 각 값을 작은따옴표로 감싸 넣고 `docker compose up -d`를 실행하세요. `oneuptime-docker-agent-config-check` 서비스가 먼저 같은 검사를 실행하며, 검사를 통과해야만 에이전트가 시작됩니다. 이 서비스가 없는 `docker-compose.yml`은 연산자를 전달하지 않습니다. [에이전트 시작](#에이전트-시작)의 파일에 자신의 값을 넣어 사용하세요.
- Docker CLI에서는 에이전트의 다른 변수와 함께 검사를 직접 실행한 다음, 같은 `-e` 플래그로 에이전트를 시작하세요:

```bash
docker run --rm \
  -e ONEUPTIME_URL="YOUR_ONEUPTIME_URL" \
  -e ONEUPTIME_INGESTION_KEY="YOUR_TELEMETRY_INGESTION_TOKEN" \
  -e DOCKER_HOST_NAME="my-docker-host" \
  -e ONEUPTIME_LOG_OPERATOR_1 \
  oneuptime/docker-agent:release validate --config=/etc/otelcol-contrib/config.yaml
```

[Kubernetes 에이전트](/docs/telemetry/kubernetes-agent#자체-로그-형식-읽기)에서 이 예시의 오퍼레이터를 설명하며, Kubernetes 에이전트도 같은 오퍼레이터를 받습니다.

## 에이전트 업그레이드

에이전트가 OneUptime보다 오래되었으면 호스트의 **개요**에 있는 **에이전트 버전** 옆에 경고 표시가 나타납니다. 표시를 선택하면 이 명령들이 보입니다.

:::tabs
@tab Docker CLI
```bash
docker pull oneuptime/docker-agent:release
docker pull oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}
docker stop oneuptime-docker-agent oneuptime-docker-ai-agent
docker rm oneuptime-docker-agent oneuptime-docker-ai-agent
```

그런 다음 [에이전트 시작](#에이전트-시작)의 `docker run` 명령 두 개를 다시 실행하세요.
@tab Docker Compose
```bash
sed -i.bak 's|oneuptime/resource-ai-agent:[A-Za-z0-9._:${}-]*|oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}|g' docker-compose.yml && rm -f docker-compose.yml.bak
docker compose pull
docker compose up -d
```
:::

`release` 태그는 항상 최신 릴리스를 가리킵니다. 버전을 고정하려면 `oneuptime/docker-agent:10.0.31`처럼 `oneuptime/docker-agent:<version>`을 사용하세요. 같은 이미지가 GitHub Container Registry에 `ghcr.io/oneuptime/docker-agent:release`로도 있습니다.

## 에이전트 제거

:::tabs
@tab Docker CLI
```bash
docker rm -f oneuptime-docker-agent
docker rm -f oneuptime-docker-ai-agent
```
@tab Docker Compose
```bash
docker compose down
```
:::

호스트는 보낸 데이터와 함께 OneUptime에 남습니다. 더 이상 필요 없다면 메뉴의 **호스트 삭제**로 삭제하세요.

## AI 에이전트

위의 명령과 Compose 파일, Docker 에이전트의 [`install.sh`](https://oneuptime.com/install/docker-agent), 그리고 [`docker-compose.yml`](https://oneuptime.com/install/docker-agent/docker-compose.yml)은 모두 **Docker AI 에이전트**를 실행합니다. 두 번째 컨테이너인 `oneuptime-docker-ai-agent`(이미지 `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`)로, OneUptime AI가 이 호스트의 인시던트나 경고를 조사하는 동안 요청하는 읽기 전용 `docker` 명령(`docker ps -a`, `docker logs --tail 200 web`, `docker container inspect web`, `docker stats --no-stream`)을 실행하고, 허용한 경우에만 지정한 컨테이너 재시작 같은 수정을 적용합니다. Collector와 같은 `ONEUPTIME_URL`, `ONEUPTIME_INGESTION_KEY`, `DOCKER_HOST_NAME`을 읽으므로 정확히 이 호스트를 담당하며, OneUptime에서 호스트의 **AI 에이전트** 페이지에 나타납니다.

- **AI 조사는 기본적으로 켜져 있습니다.** 에이전트가 연결되면 OneUptime AI가 에이전트로 이 호스트의 인시던트와 경고를 조사하며, 호스트의 **개요**에 에이전트 상태가 표시됩니다. 중지하려면 에이전트가 실행되는 곳에서 `ONEUPTIME_AI_INVESTIGATION=false`를 설정하거나(AI 에이전트 페이지의 **AI가 할 수 있는 작업** 아래 **변경**에서 방법을 볼 수 있습니다) 에이전트를 빼세요.
- `ONEUPTIME_AI_ALLOW_WRITES=true`로 시작하지 않는 한 읽기 전용입니다. `ONEUPTIME_AI_WRITE_TARGETS`(예: `web-*,api-*`)가 수정이 건드릴 수 있는 컨테이너를 제한합니다. 수정 실행 방식을 정하려면 `ONEUPTIME_AI_FIXES`도 지정해 시작하세요. `ask-for-approval`(사람이 하나씩 승인), `automatic`, `bypass-approval` 중 하나이며, AI 에이전트 페이지에는 읽기 전용으로 표시됩니다([에이전트가 설정하는 AI가 할 수 있는 작업](/docs/ai/infrastructure-ai-agents#ai가-할-수-있는-일-에이전트가-설정)).
- 소켓을 root가 소유하므로 Docker 소켓을 마운트한 채 root로 실행됩니다. 그리고 `:ro`이든 아니든 소켓을 사용할 수 있는 사람은 이 호스트의 root입니다. 한계는 에이전트의 명령 정책입니다. `exec`, `run`, `rm`, `prune`은 절대 실행하지 않으며, 자기 자신, Collector, `ONEUPTIME_AI_PROTECTED_TARGETS`(컨테이너 이름 glob)에 있는 것은 절대 변경하지 않습니다. `docker inspect` 출력의 환경 변수 값은 호스트를 떠나기 전에 마스킹됩니다.
- `install.sh --no-ai-agent`는 이를 빼고, `docker rm -f oneuptime-docker-ai-agent`는 제거합니다. 업그레이드는 Collector와 같습니다. `docker pull oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`를 실행하고, 제거한 다음, 다시 시작하세요.

실행할 수 있는 명령, 수정 방식, 문제 해결 방법은 [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#docker-및-podman-호스트)를 참조하세요.

## 문제 해결

:::details 에이전트가 "client version is too new"로 다시 시작됨
에이전트의 로그에 다음이 표시됩니다:

```text
Error: cannot start pipelines: failed to start "docker_stats" receiver:
Error response from daemon: client version 1.44 is too new.
Maximum supported API version is 1.41
```

데몬은 자체 최대 버전보다 새로운 클라이언트를 거부하므로, 리시버가 시작되지 않고 Collector도 함께 종료됩니다. 에이전트는 `DOCKER_API_VERSION`이 버전을 지정하지 않는 한 데몬과 버전을 협상하지만(`HEAD /_ping` 한 번, 그다음 데몬 자체의 최대 버전), 이전 에이전트 이미지는 `1.44`로 고정되어 있었고 Docker Engine 20.10부터 24까지는 이를 거부합니다. [에이전트를 업그레이드하고](#에이전트-업그레이드) `-e DOCKER_API_VERSION` 없이 시작하세요(또는 Compose에서 `DOCKER_API_VERSION`을 빼세요).

그래도 버전을 고정하려면 데몬의 최대 버전을 넘지 않는 값을 사용하세요:

```bash
docker version --format '{{ .Server.APIVersion }}'
```

그런 다음 `docker run`에 `-e DOCKER_API_VERSION=1.41`(또는 확인한 값)을 추가하거나 Compose에서 `DOCKER_API_VERSION`을 설정하세요. 새 데몬도 이전 API 버전을 계속 제공하므로 이 설정은 업그레이드 후에도 유효합니다.
:::

:::details Docker 소켓 권한 거부
에이전트는 `/var/run/docker.sock`을 읽으려면 root로 실행되어야 합니다. `docker run` 명령에 `--user 0:0`이, Compose에는 `user: "0:0"`이 있는지 확인하세요.
:::

:::details 호스트가 연결 끊김으로 표시됨
1. 에이전트가 실행 중인지 확인하세요: `docker ps --filter name=oneuptime-docker-agent`
2. 로그에서 오류를 찾으세요: `docker logs oneuptime-docker-agent 2>&1 | grep -i error`
3. `ONEUPTIME_URL`과 `ONEUPTIME_INGESTION_KEY`을 확인하세요. 키는 비활성화되지 않은 유효한 수집 키여야 합니다.
4. 호스트가 네트워크를 통해 OneUptime URL에 도달할 수 있는지 확인하세요.
:::

:::details 메트릭이 나타나지 않음
1. Docker 소켓이 에이전트에 마운트되어 있는지 확인하세요. 이미지에 셸이 없으므로 같은 마운트를 공유하는 일회용 컨테이너에서 확인합니다: `docker run --rm --volumes-from oneuptime-docker-agent alpine:3.19 ls -la /var/run/docker.sock`
2. 로그에서 내보내기 오류를 찾으세요: `docker logs oneuptime-docker-agent 2>&1 | tail -100`
3. 수집 키가 유효하고 만료되지 않았는지 확인하세요.
:::

:::details 컨테이너 CPU가 평평한 선으로 나타남
오래된 에이전트는 `docker_stats` 리시버가 직접 계산한 CPU 값을 보냅니다. Collector 0.150.0부터 리시버는 이 값을 통계 측정 한 번으로 계산합니다. 컨테이너가 시작된 뒤 사용한 전체 CPU를 호스트가 부팅된 뒤 사용한 전체 CPU로 나눈 값입니다. 이 선은 거의 움직이지 않고 부하를 따라가지 않지만 `container.cpu.usage.total`은 따라갑니다. [에이전트를 업그레이드하세요](#에이전트-업그레이드). 두 번째 측정부터 각 컨테이너가 30초 간격마다 사용한 CPU를 보냅니다. 이미 저장된 측정값은 그대로 남습니다.
:::

:::details Container Restart Loop가 작동하지 않거나 재시작을 놓침
오래된 에이전트는 `container.restarts.increase`를 보내지 않습니다. 이는 각 컨테이너의 이전 샘플 이후의 재시작 횟수로, 템플릿이 이를 합산합니다. [에이전트를 업그레이드하세요](#에이전트-업그레이드). 각 컨테이너의 두 번째 샘플부터 모든 재시작이 집계됩니다. 업그레이드 전에 이 템플릿으로 만든 모니터는 대신 1분 안에 `container.restarts`가 얼마나 늘었는지를 읽으므로 루프 재시작의 절반 정도를 놓칩니다. 그 모니터를 삭제하고 템플릿으로 다시 만드세요.
:::

:::details 메트릭은 도착하지만 컨테이너 로그가 없음
컨테이너가 `json-file`이 아닌 다른 로그 드라이버를 사용하고 있을 가능성이 큽니다. 에이전트가 감시하는 파일과 컨테이너가 사용하는 드라이버를 확인하세요:

```bash
docker logs oneuptime-docker-agent 2>&1 | grep -E "Started watching file|no files match"
docker inspect <container> --format '{{.HostConfig.LogConfig.Type}}'
```

에이전트가 `no files match the configured criteria`를 보고하면 [컨테이너 로그에는 json-file 로그 드라이버가 필요](#컨테이너-로그에는-json-file-로그-드라이버가-필요)에 나온 대로 컨테이너를 `json-file`로 전환하고 다시 만드세요.
:::

:::details 로그가 다른 호스트에 있거나 호스트 이름이 docker-host임
호스트 이름은 `DOCKER_HOST_NAME`에서 옵니다. 이것 없이 시작한 에이전트는 `docker-host`로 보고하므로 그렇게 설정한 모든 호스트가 같은 호스트처럼 보입니다. 나중에 이름을 바꾸면 OneUptime은 두 번째 호스트를 등록하고, 새 데이터는 그쪽에 들어갑니다. 각 호스트에서 `DOCKER_HOST_NAME`을 고유한 이름으로 설정하고 에이전트를 다시 만드세요. 에이전트가 보고하는 이름을 확인하려면:

```bash
docker inspect oneuptime-docker-agent --format '{{range .Config.Env}}{{println .}}{{end}}' | grep DOCKER_HOST_NAME
```
:::

## 다음 단계

:::cards
- [Docker 모니터](/docs/monitor/docker-monitor): 컨테이너 CPU, 메모리, 재시작에 대해 경고를 보냅니다.
- [데이터베이스](/docs/telemetry/databases): 호스트의 데이터베이스 컨테이너가 발견되어 전용 페이지가 생깁니다.
- [Kubernetes 에이전트](/docs/telemetry/kubernetes-agent): 대신 Kubernetes 클러스터를 모니터링합니다.
- [호스트 OpenTelemetry 수집기](/docs/telemetry/host-otel-collector): 머신 자체(CPU, 디스크, 프로세스, 로그)를 모니터링합니다.
:::
