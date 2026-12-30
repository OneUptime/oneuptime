# 아키텍처

자체 호스팅한 OneUptime 설치는 몇 개의 컨테이너로 이루어집니다. 모든 요청이 들어오는 ingress 하나, 일을 처리하는 앱 이미지 하나, 모니터의 검사를 실행하는 프로브, 그리고 데이터 저장소입니다. 이 페이지는 이들이 어떻게 맞물리는지, 각각 무엇을 하는지, 어떤 연결이 네트워크 경계를 넘는지 보여 줍니다.

```mermaid title="자체 호스팅한 OneUptime 설치"
flowchart TB
    People["사람과 브라우저"]
    Senders["텔레메트리 송신자:<br/>OpenTelemetry,<br/>Fluent Bit,<br/>syslog, 에이전트"]
    Targets["모니터링 대상:<br/>내부와 공개"]
    subgraph Install["내 네트워크"]
        direction TB
        Ingress["Ingress<br/>(Nginx, TLS)"]
        App["앱<br/>대시보드, 상태 페이지,<br/>API, 수집,<br/>백그라운드 작업"]
        Runner["글로벌 Runner"]
        Probe["프로브"]
        subgraph Data["데이터 저장소"]
            direction LR
            Postgres[("PostgreSQL<br/>구성, 상태,<br/>큐")]
            ClickHouse[("ClickHouse<br/>로그, 메트릭,<br/>트레이스")]
            Valkey[("Valkey<br/>(선택 사항)<br/>캐시, 카운터,<br/>잠금")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"작업 맡기,<br/>결과 보내기"| App
    Probe -->|"작업 가져오기,<br/>결과 보내기"| App
    Probe -->|"HTTP, TCP, ping,<br/>DNS, SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## 이 그림이 보여 주는 것

- 사람들은 **ingress**를 통해 OneUptime에 접근합니다. ingress는 TLS를 종료하고 각 요청을 앱으로 보냅니다. Dashboard, 상태 페이지, API, 그리고 텔레메트리가 전송되는 모든 수집 엔드포인트가 그 대상입니다.
- **앱**은 상태와 백그라운드 작업의 큐를 PostgreSQL에, 텔레메트리를 ClickHouse에 보관합니다. 캐시와 카운터와 잠금은 Valkey(Redis 7.2의 BSD 라이선스 포크)가 실행되는 곳에서는 Valkey에 있으며, 이때 Valkey는 실시간 업데이트도 전달합니다. Helm 차트는 Valkey를 실행합니다. Docker Compose는 켰을 때만 실행하며, 그렇지 않으면 앱이 직접 보관합니다.
- **프로브**는 클러스터 안(권장) 및/또는 네트워크의 다른 곳에서 실행할 수 있습니다. 프로브가 모니터링할 수 있는 것은 다음과 같습니다.
  - 방화벽 뒤의 내부/비공개 서비스.
  - 인터넷의 외부/공개 리소스.
- 프로브 결과는 앱으로 보내져 PostgreSQL의 큐에 들어가고, 백그라운드 작업이 처리해 데이터 저장소에 기록합니다. 네트워크의 다른 곳에 있는 프로브는 ingress를 거쳐 OneUptime URL로 앱에 닿습니다.
- 텔레메트리(메트릭, 트레이스, 로그 등)는 같은 앱이 수집해 ClickHouse에 저장합니다.

> [!NOTE]
> 기본 제공되는 것 대신 외부 PostgreSQL, Valkey(또는 Redis), ClickHouse를 사용하면 앱은 대신 외부 엔드포인트에 연결합니다. 논리적인 흐름은 같습니다.

## 구성 요소

| 구성 요소 | Docker Compose 서비스 | Helm 차트 | 하는 일 |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | TLS를 종료하고, 호스트 이름과 상태 페이지 도메인을 제공하며, 모든 요청을 앱으로 보냅니다. |
| 앱 | `app` | `app` | Dashboard, 상태 페이지, API와 수집 엔드포인트, 그리고 따로 분리하지 않는 한 백그라운드 작업까지 맡습니다. |
| Worker | `app`의 일부 | `worker`(기본값은 꺼짐) | 백그라운드 작업을 별도의 파드에서 실행해, 무거운 큐 처리가 API 요청과 경쟁하지 않게 합니다. |
| Critical worker | `app`의 일부 | `criticalWorker`(medium 스케일 프로필부터 켜짐) | 온콜 호출과 에스컬레이션, 프로브의 결과, 텔레메트리 모니터의 평가, 새 인시던트의 후속 작업을 별도의 파드에서 실행해, 텔레메트리가 몰려도 이들이 느려지지 않게 합니다. |
| Telemetry writer | `app`의 일부 | `telemetryWriter`(기본값은 꺼짐) | 모든 ClickHouse 삽입을 수행하는 고정 크기 계층으로, 워커가 얼마나 확장되든 삽입이 일정한 한도에 머물게 합니다. |
| 프로브 | `probe-1` | `probes` | 모니터 검사를 실행하고 결과를 돌려보냅니다. 기본 제공되는 프로브는 모두 모든 프로젝트가 쓸 수 있는 글로벌 프로브입니다. |
| Browser runner | `browser-runner` | `browserRunner` of each of `probes` | The browsers a probe runs its synthetic monitors in, beside the probe. Only that probe reaches it. |
| 글로벌 Runner | `global-runner` | `globalRunner` | [글로벌 Runner](/docs/runbooks/agents#글로벌-runner)입니다. 자체 Runner를 고르지 않은 모든 프로젝트의 JavaScript 단계를 각각 인터넷에만 접근할 수 있는 샌드박스에서 실행하고, Runner를 고르지 않은 모든 코드 저장소에서 OneUptime AI의 코드 수정을 실행합니다. 자체 키를 가지며 서버의 다른 것은 아무것도 갖지 않습니다. Bash, SSH, kubectl 단계는 실행되어야 할 곳에 설치한 [Runner](/docs/runbooks/agents)에서 실행됩니다. |
| PostgreSQL | `postgres` | `postgresql` 또는 `postgresOperator.cnpg` | 프로젝트, 모니터, 인시던트, 사용자와 그 밖의 모든 설정과 상태. 백그라운드 작업의 큐. |
| ClickHouse | `clickhouse` | `clickhouse` 또는 `clickhouseOperator.altinity` | 로그, 메트릭, 트레이스, 예외, 프로파일, 모니터 로그. |
| Valkey | `valkey` | `valkey`(기본적으로 꺼짐) | 캐시, 카운터, 잠금, 그리고 대기 중인 푸시 수신 확인 같은 수명이 짧은 상태(Valkey가 실행되는 곳에서). 앱의 복제본이 둘 이상이면 필요합니다. |
| ClamAV | `clamav` | `clamav`(기본값은 꺼짐) | 사람들이 보낸 파일을 저장하기 전에 악성코드가 있는지 검사합니다. 켰을 때만 실행됩니다. Docker Compose에서는 `COMPOSE_PROFILES=clamav`, Helm에서는 `clamav.enabled`입니다. |
| SIP Voice Gateway | `sip-voice-gateway` | `sipVoiceGateway`(기본값은 꺼짐) | OneUptime의 전화를 자체 SIP 전화 시스템을 통해 걸며, 음성은 서버에서 만듭니다. 전화 서비스 제공업체에 연결할 수 없는 설치를 위한 것입니다([에어갭 환경 SMS 및 통화](/docs/self-hosted/air-gapped-sms-and-calls) 참고). 켰을 때만 실행됩니다. Docker Compose에서는 `COMPOSE_PROFILES=sip-voice-gateway`, Helm에서는 `sipVoiceGateway.enabled`입니다. |

앱의 모든 역할은 같은 이미지입니다. Docker Compose는 이들을 하나의 `app` 컨테이너에서 실행하고, Helm 차트는 worker와 telemetry writer를 각각 별도의 배포로 실행할 수 있습니다. 각 계층의 크기를 정하는 방법은 [크기 산정 및 용량 계획](/docs/installation/sizing)을 참고하세요.

## 백그라운드 작업

OneUptime이 스스로 하는 일의 대부분은 PostgreSQL의 큐를 거쳐 백그라운드 작업으로 실행됩니다. 온콜 호출과 에스컬레이션, 하트비트 검사, 구독자 알림, 프로브 결과, 워크플로, 런북, 그리고 OneUptime이 자신에 대해 마스터 관리자에게 보내는 알림이 그렇습니다.

서버는 `DISABLE_QUEUE_WORKERS=true`로 실행되지 않는 한 큐를 처리합니다:

- **Docker Compose:** `app` 컨테이너가 처리합니다. `docker-compose.scale.yml`의 `worker` 프로필을 쓰면서 `DISABLE_QUEUE_WORKERS=true`를 설정하면 대신 `worker` 컨테이너가 처리합니다.
- **Kubernetes:** `app` 파드가 처리합니다. `worker.enabled`를 설정하면 차트가 `app` 파드에 `DISABLE_QUEUE_WORKERS=true`를 설정하고, 대신 `<release>-worker` 파드가 처리합니다.

`WORKER_QUEUES`는 서버가 작업을 가져올 큐를 지정해, 사람을 호출하는 작업이 대량의 텔레메트리와 따로 실행되게 합니다. medium 스케일 프로필부터 차트는 `<release>-critical-worker` 파드를 실행합니다. 이 파드는 온콜 호출과 에스컬레이션, 프로브의 결과, 텔레메트리 모니터의 평가, 새 인시던트의 후속 작업만 맡고(`WORKER_QUEUES=critical`), `app`과 `worker` 파드는 이 큐들을 이 파드에 맡깁니다(`WORKER_QUEUES=-critical`). 그러면 텔레메트리가 몰려도 호출이 느려지지 않습니다. Docker Compose에서는 `docker-compose.scale.yml`의 `critical-worker` 프로필이 같은 일을 합니다.

Enterprise Edition에서는 **Admin Dashboard > OneUptime 상태 > 백그라운드 큐**에 각 큐의 작업을 가져가는 워커 수와 각 워커가 실행하는 릴리스가 표시됩니다.

### 어떤 서버도 큐를 처리하지 않을 때

어떤 서버도 큐에서 작업을 가져가지 않으면 그 큐의 작업은 기다리기만 하고 하나도 실행되지 않지만, 큐는 조용해 보입니다. 예약 작업마다 다음 실행 하나만 그곳에서 기다리므로 대기 중으로 집계되는 것이 거의 없기 때문입니다. **OneUptime 상태** 맨 위, `npm run doctor`, `HelmChart/Public/diagnose.sh`는 이런 큐를 알려 주며, 온콜 호출이나 알림이 그 안에 있으면 고쳐야 할 것으로 알려 줍니다. 또한 워커가 연결되어 있는데도 큐의 예약 작업이 5분 넘게 늦어질 때와, 마스터 관리자에게 알림과 용량 이메일을 보내는 OneUptime 자체 검사가 15분 동안 실행되지 않았을 때도 알려 줍니다.

서버가 다시 큐를 처리하게 하려면:

- **Docker Compose:** `config.env`에 `DISABLE_QUEUE_WORKERS=false`를 설정해 `app` 컨테이너가 처리하게 하세요. 또는 `worker` 컨테이너를 유지하세요. `config.env`에 `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`과 `COMPOSE_PROFILES=worker`를 넣으면 `npm start`와 `npm run update`가 이 컨테이너를 유지합니다. 그런 다음 `npm start`를 실행하세요. `worker` 컨테이너가 실행 중이면 `npm run logs -- worker`로 로그를 읽으세요.
- **Kubernetes:** worker 파드가 작업을 가져가지 않는 이유를 확인하세요:

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  계속 다시 시작되는 파드는 대개 메모리가 부족합니다. `worker.resources`를 늘린 다음 `helm upgrade`를 실행하세요.

그 큐가 `WORKER_QUEUES=-critical`이 critical worker에 맡기는 큐(`WorkerCritical`, `MonitorIngest`, `TelemetryMonitorEvaluation`, `RecordCreatedFollowUp`)라면, 해결 방법은 대신 critical worker를 가리킵니다. Docker Compose에서는 `COMPOSE_PROFILES`에 `critical-worker`가 있는지 확인하고, `npm start`를 실행한 다음, `npm run logs -- critical-worker`로 로그를 읽으세요. 그 큐의 작업이 실패하는 이유가 거기에 나옵니다. Kubernetes에서는 같은 방법으로 `<release>-critical-worker` 파드가 작업을 가져가지 않는 이유를 확인하고, 로그에서 그 큐의 작업이 실패하는 이유를 확인하세요. 계속 다시 시작되는 파드에는 `criticalWorker.resources`를 늘리세요. critical worker가 뒤처지면 OneUptime 상태는 Docker Compose에서는 `CRITICAL_WORKER_REPLICAS`를, Kubernetes에서는 `criticalWorker.keda.maxReplicas` 또는 `criticalWorker.replicaCount`를 알려 줍니다.

OneUptime은 워커 수를 PostgreSQL에서 셉니다. 각 워커는 큐의 작업을 가져가고 있음을 30초마다 그곳에 기록합니다. 이를 읽을 수 없으면 OneUptime은 큐가 정상이라고 하는 대신 셀 수 없다고 알립니다. **OneUptime 상태** 맨 위, `npm run doctor`, `HelmChart/Public/diagnose.sh`는 **큐 워커**를 실행할 수 없었던 검사로 알려 주고, 백그라운드 큐 페이지는 그 워커를 알 수 없음으로 표시합니다.

### 예약 작업이 멈추거나 계속 실패할 때

OneUptime은 이 큐에서 240개 정도의 예약 작업을 실행합니다. 온콜 에스컬레이션, 하트비트 검사, 보존, 인증서 갱신, 그리고 Enterprise Edition에서는 백업입니다. OneUptime 자체 텔레메트리를 어딘가로 보내든 보내지 않든, 각 실행은 언제 시작했는지, 얼마나 걸렸는지, 어떻게 끝났는지를 PostgreSQL에 기록합니다. 모든 에디션에서 **Admin Dashboard > OneUptime 상태 > 예약 작업**에 모든 작업이 일정, 마지막 실행, 그 실행이 어떻게 끝났는지, 몇 번 연속으로 실패했는지와 함께 나열됩니다.

**OneUptime 상태** 맨 위, `npm run doctor`, `HelmChart/Public/diagnose.sh`는 다음을 알려 줍니다:

- 실행 간격의 세 배가 지나도록 시작되지 않은 작업. 다음 실행이 큐에 들어가지 않았을 수 있습니다. 어떤 서버도 처리하지 않는 큐의 작업은 위에서 설명한 그 큐의 발견 사항에 맡깁니다.
- 마지막 세 번의 실행이 실패했거나 시간이 다 된 작업과 그 마지막 오류. 실패한 실행은 다시 실행되지 않으며, 작업의 다음 예약 실행이 재시도입니다.
- 이전 실행이 아직 진행 중이어서 마지막 세 번의 실행을 건너뛴 작업. 한 번의 실행이 작업의 일정이 허용하는 것보다 오래 걸리므로, 작업이 일정보다 드물게 실행됩니다.

시작되지 않았거나 계속 실패하는 작업은 온콜, 에스컬레이션, 하트비트 작업이면 고쳐야 할 것이고, 그 밖에는 살펴볼 만한 것입니다. 건너뛴 작업은 살펴볼 만한 것입니다. 소유자 알림 작업처럼 디스패처가 할 일이 있을 때만 실행하는 작업은 실행되지 않는다고 알리지 않으며, 대신 그 디스패처를 알립니다. 새 설치에서는 기록된 실행이 없는 작업을 실행 간격의 세 배가 지날 때까지 알리지 않습니다.

멈춘 작업은 다음 실행이 큐에 들어가면 다시 실행됩니다. 큐를 처리하는 각 서버는 시작할 때 모든 작업의 다음 실행을 큐에 넣고, 사라진 실행은 예정 시각에서 몇 초 안에 다시 넣습니다. 큐에 넣지 못한 실행마다 `Could not queue the run of`와 함께 오류로 기록합니다. 작업이 실패하는 이유를 보려면 그 서버들의 로그에서 작업 이름을 찾아 읽으세요:

- **Docker Compose:** `npm run logs -- app`, 또는 `worker` 컨테이너가 큐를 처리할 때는 `npm run logs -- worker`.
- **Kubernetes:** `kubectl logs deploy/<release>-app`, 또는 `worker.enabled`를 설정했을 때는 `kubectl logs deploy/<release>-worker`.

### 백그라운드 작업이 계속 실패할 때

마지막 시도 뒤에 완전히 실패한 백그라운드 작업은 데이터, 마지막 오류, 마지막으로 남긴 로그 줄과 함께 큐별로 PostgreSQL에 보관됩니다. 오류와 로그 줄에서는 비밀 정보를 뺍니다. 큐는 최근에 실패한 작업 100개를 보관하고, `MonitorIngest`와 `TelemetryMonitorEvaluation`은 최근 50개를, 감사 로그는 아래에서 설명하듯이 더 많이 보관합니다. 시간 제한에 걸려 멈췄다가 유예 시간 안에 돌아온 실행은 실패가 아닙니다.

모든 에디션에서 **Admin Dashboard > OneUptime 상태 > 백그라운드 큐**에는 지난 1시간 동안 실패한 백그라운드 작업이 나열됩니다. 각 작업이 지난 15분과 1시간 동안 몇 번 실패했는지, 처음과 마지막으로 언제 실패했는지, 마지막에 왜 실패했는지가 표시됩니다. 큐가 보관하는 실패한 작업만 집계됩니다. 한 큐에서 작업이 지난 15분 동안 10개 이상 실패하면 **OneUptime 상태** 맨 위, `npm run doctor`, `HelmChart/Public/diagnose.sh`가 그 큐와 마지막으로 실패한 작업, 그 오류를 살펴볼 만한 것으로 알려 줍니다. Enterprise Edition에서는 **Admin Dashboard > OneUptime 상태 > 백그라운드 큐**에 그 큐가 실패 중으로 표시되고, 지난 1시간 동안 실패가 그보다 적은 큐는 실패 횟수와 함께 표시됩니다. 큐가 보관하는 실패한 작업은 아무리 오래되었더라도 더 이상 큐를 빨간색으로 만들지 않습니다.

작업이 실패하는 이유를 보려면 목록에 표시된 오류를 읽은 다음, 위의 명령으로 큐를 처리하는 서버의 로그를 읽으세요. 각 실패는 작업 이름과 함께 `Queue job failed`로 기록됩니다. 오류가 가리키는 것을 고치세요. 대개 OneUptime을 거부하는 메일 서버, 웹훅 또는 다른 서비스입니다. 작업이 더 이상 실패하지 않으면 1시간이 지나면서 횟수가 줄어듭니다.

고친 뒤에는 실패한 작업을 다시 실행하세요. 목록의 작업마다, 그 작업의 실패한 작업을 각각 한 번 더 실행하는 **다시 시도**와, 확인하면 데이터와 함께 지우는 **버리기**가 있습니다. 둘 다 큐가 보관하는 그 작업의 실패한 작업 모두에 적용되며, 아무리 오래된 것이라도 마찬가지입니다. Enterprise Edition에서는 **백그라운드 큐**에서 큐 옆의 **실패 보기**가 그 큐의 실패한 작업을 **모두 다시 시도**, **모두 버리기**와 함께 보여 줍니다. 마스터 관리자만 쓸 수 있으며, 쓸 때마다 **Admin Dashboard > OneUptime 상태 > 상태 로그**에 누가, 어느 큐와 작업에, 몇 개의 작업에 썼는지 기록됩니다. 이제 이 일에 큐 대시보드(`ENABLE_QUEUE_DASHBOARD`)가 필요하지 않습니다.

### 감사 로그 항목을 저장하지 못했을 때

워커는 각 감사 로그 항목을 ClickHouse에 저장합니다. ClickHouse가 삽입을 거부하면 그 항목을 담은 작업이 하루 정도 다시 시도됩니다. 그래도 실패하는 작업은 아무리 오래되었더라도 감사 로그의 실패한 작업 가운데 최근 10,000개 안에서 보관되며, 재시작, 배포, 새 워커가 더 이상 이를 지우지 않습니다. 그 항목은 다른 어디에도 저장되지 않습니다.

감사 로그에 그런 작업이 남아 있는 동안 **OneUptime 상태** 맨 위와 `npm run doctor`가 최소 몇 개의 항목인지와 함께 이를 알려 줍니다. 작업 하나에는 항목이 하나 이상 담겨 있습니다. 예를 들어 디스크에 여유가 생겨 ClickHouse가 다시 삽입을 받아들이면, **OneUptime 상태**의 첫 페이지에서 그 발견 사항 아래의 **다시 시도**를 고르세요. 각 작업이 한 번 더 실행되며, 워커가 항목을 저장하면 저장된 시각으로 감사 로그에 표시됩니다. Enterprise Edition에서는 **백그라운드 큐**의 `AuditLogWrite` 큐 실패에서 **모두 다시 시도**도 같은 일을 합니다. **버리기**는 항목을 영구히 지웁니다. 둘 다 마스터 관리자만 할 수 있으며, 할 때마다 **Admin Dashboard > OneUptime 상태 > 상태 로그**에 기록됩니다.

### 프로세스가 계속 다시 시작될 때

모든 OneUptime 서버 프로세스(앱, 그리고 따로 실행되는 곳에서는 worker, ingest, telemetry writer)는 10초마다 Valkey에 버전, 메모리, 이벤트 루프가 얼마나 오래 막혔는지를 보고합니다. 모든 에디션에서 **Admin Dashboard > OneUptime 상태 > 프로세스**에 이 프로세스들이 지난 24시간 동안의 각 실행이 어떻게 끝났는지와 함께 나열됩니다. 중지됨, 정상 종료되지 않음, 충돌, 또는 오류의 첫 줄과 함께 시작 실패입니다. 시작 실패는 하루 동안 목록에 남으므로, 고친 뒤에도 이유를 읽을 수 있습니다.

**OneUptime 상태** 맨 위, `npm run doctor`, `HelmChart/Public/diagnose.sh`는 다음과 같을 때 알려 줍니다:

- 정상 종료되지 않거나, 충돌하거나, 시작에 실패한 실행 뒤에 컨테이너나 파드가 1시간 안에 3번 이상 다시 시작되었을 때. 10번부터는 고쳐야 할 것입니다. 롤링 업그레이드, 스케일 아웃, `docker compose restart`는 각 프로세스를 정상적으로 멈추거나 새 파드를 시작하므로 집계되지 않습니다.
- 프로세스가 마지막 세 번의 보고에서 매번 컨테이너 메모리 제한의 90%를 넘게 사용했을 때, 또는 Node.js로 실행되는 이전 릴리스의 프로세스가 힙의 90%를 넘게 사용했을 때.
- 프로세스의 이벤트 루프가 마지막 세 번의 보고에서 매번 1초 이상 막혔을 때.
- 한 역할의 프로세스가 한동안 하나도 보고하지 않았고, 마지막 프로세스들이 정상적으로 멈추지 않았을 때.

정상 종료 없이 끝난 실행은 강제로 종료된 것입니다. 대부분 메모리가 부족해서이고, 때로는 상태 검사 실패나 노드 유실 때문입니다. 마지막에 메모리를 90% 이상 사용했다면 OneUptime은 메모리가 부족했을 것이라고 알려 줍니다. 프로세스에 메모리를 더 주려면:

- **Docker Compose:** OneUptime의 컨테이너에는 메모리 제한이 없으므로 서버에 메모리를 더 할당하세요. 작은 서버에서는 대신 저사양 RAM 프로필을 켜세요. `config.env`에 `ONEUPTIME_COMPOSE_OVERLAY=low-ram`과 `SERVER_PRODUCTS=monitoring-and-status-pages`를 설정한 다음 `npm start`를 실행하면 됩니다. 이 프로필에서는 각 컨테이너에 메모리 제한이 있습니다. 앱의 제한을 높이려면 `docker-compose.override.yml`의 `app` 아래에 `mem_limit`을 설정한 다음 `npm start`를 실행하세요. 컨테이너가 멈추기 전에 기록한 내용은 `docker compose logs app`으로 읽으세요.
- **Kubernetes:** 값에서 `app.resources.limits.memory`를 늘린 다음(해당 파드라면 `worker`, `telemetryWriter` 또는 `ingest` 아래의 같은 값) `helm upgrade`를 실행하세요. 파드가 마지막으로 다시 시작되기 전에 기록한 내용은 `kubectl logs --previous <pod>`로 읽으세요.

Valkey가 다운되면 페이지가 프로세스를 나열할 수 없으며, OneUptime 상태는 이를 실행할 수 없었던 검사 가운데 하나로 나열합니다.

### OneUptime의 각 부분이 서로 다른 릴리스나 설정으로 실행될 때

업그레이드 뒤에 따라오지 않은 OneUptime의 부분은 이전 릴리스를 계속 실행합니다. 이미지를 받지 못해 이전 파드가 계속 서비스하게 두는 새 파드, 이전 태그에 고정된 워커, 다시 만들어지지 않은 컨테이너, 직접 시작한 글로벌 프로브나 Runner가 그렇습니다. 모든 에디션에서 **Admin Dashboard > OneUptime 상태 > 버전**에 이 서버의 릴리스, 빌드, 에디션, 모든 서버 프로세스, 모든 글로벌 프로브와 그 레플리카, 모든 글로벌 Runner, 그리고 PostgreSQL, ClickHouse, Valkey가 각각 보고하는 버전이 나열됩니다. 서버와 다른 릴리스의 부분은 업데이트 방법과 함께 표시됩니다.

모든 에디션에서 **Admin Dashboard > OneUptime 상태 > 글로벌 프로브**에 글로벌 프로브와 글로벌 Runner가 함께 나열됩니다. 각각이 연결되어 있는지, 서버와 비교한 릴리스, 마지막으로 확인된 시각이 나옵니다. 글로벌 프로브의 행에는 지연되었는지, 레플리카 몇 개가 보고하는지, 그중 몇 개에 문제가 있는지, 얼마나 바쁜지, 결과를 몇 개 버렸는지, 그리고 레플리카를 실행하는 오토스케일러도 나옵니다. 프로브나 Runner를 가리키는 OneUptime 상태의 발견 사항은 그 행에 있으며, 각각 해결 방법이 있는 개요를 엽니다. 런북과 코드가 모두 꺼져 있으면 Runner에서 실행되는 작업이 없으므로 아무것도 나열되지 않습니다.

모든 에디션에서 **Admin Dashboard > OneUptime 상태 > 글로벌 프로브**의 **프로브 레플리카**에는 지난 5분 동안 보고한, 연결된 각 프로브의 레플리카가 보고한 내용과 함께 나열됩니다. 릴리스, 마지막 보고 시각, 무엇이 잘못되었는지와 언제부터 실행 중인지, 한 번에 실행할 수 있는 수 중 실제로 함께 실행하는 검사, 신세틱 브라우저 검사, 네트워크 디바이스 폴링의 수, 전송 대기 중인 결과와 시작 이후 버린 결과, 가장 긴 멈춤, 메모리, 그리고 핑을 보내고 브라우저를 실행할 수 있는지가 나옵니다. OneUptime 상태의 발견 사항이 가리키는 숫자에는 표시가 붙습니다. 결과나 검사를 잃은 곳은 빨간색, 그 밖에는 주황색입니다. OneUptime 상태는 연결된 모든 글로벌 프로브의 레플리카를 먼저 읽고, 그다음 마지막으로 보고한 사용자 지정 프로브의 레플리카를 읽어 모두 200개 프로브까지 읽으므로, 사용자 지정 프로브가 많이 연결되어 있어도 글로벌 프로브의 발견 사항은 빠지지 않습니다.

각 서버 프로세스는 자신이 읽은 설정도 보고합니다. **OneUptime 상태** 맨 위, `npm run doctor`, `HelmChart/Public/diagnose.sh`는 다음과 같을 때 알려 줍니다:

- 서버 프로세스들이 10분 넘게 서로 다른 버전으로 나란히 실행되었을 때. 각 버전의 역할과 호스트를 알려 줍니다. 롤링 업그레이드는 몇 분 안에 파드를 교체하므로 보고되지 않습니다.
- 모든 프로세스가 공유해야 하는 설정이 10분 넘게 프로세스마다 다를 때. `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `DATABASE_NAME`, `CLICKHOUSE_DATABASE`, `HOST`, `HTTP_PROTOCOL`, 그리고 app, ingest, worker 프로세스 사이의 `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY`입니다. 발견 사항은 설정과 각 쪽의 프로세스를 알려 주며, 값은 절대 알려 주지 않습니다. 각 프로세스는 값이나 값의 단순 해시가 아니라 키를 사용한 지문을 비교하며, 지문은 서버를 떠나지 않습니다.
- `NODE_TLS_REJECT_UNAUTHORIZED=0`이나 OneUptime에 함께 제공된 `ENCRYPTION_SECRET`이 일부 프로세스에만 설정되어 있을 때. 어느 프로세스가 응답하든 해당 프로세스를 알려 줍니다.
- 어떤 프로세스에서든 설정에 잘못된 값이 있을 때. `DATABASE_MAX_OPEN_CONNECTIONS (worker)`처럼 대신 기본값을 쓰는 역할을 알려 줍니다.
- 서버의 릴리스가 10분 동안 실행된 뒤에도 연결된 글로벌 프로브가 서버와 마이너 버전 하나 이상 차이 나는 릴리스를 실행하거나, 그 레플리카들이 10분 동안 서로 다른 릴리스로 나란히 실행되었을 때. 서버의 사전 릴리스와 테스트 빌드는 비교하지 않습니다.

모든 부분을 하나의 릴리스와 같은 설정으로 맞추려면:

- **Docker Compose:** 각 설정을 `config.env`에 한 번만 설정하고, 한 서비스에만 그 설정을 지정하는 `docker-compose.override.yml`이 있으면 거기서 빼낸 다음 `npm start`를 실행하세요. `config.env`가 지정하는 릴리스(`APP_TAG`)로 모든 컨테이너를 다시 만듭니다. `npm run update`는 Docker Compose가 실행하는 프로브와 Runner도 업데이트합니다.
- **Kubernetes:** 각 설정을 한 구성 요소의 `extraEnv`가 아니라 값에서 모든 구성 요소에 대해 한 번만 설정하고 `helm upgrade`를 실행하세요. 새 파드가 이전 파드를 대체하지 않으면 `kubectl rollout status deployment/<name>`과 `kubectl describe pod <pod>`가 이유를 보여 줍니다. 바꾼 Secret의 이전 값을 그대로 가진 파드는 다시 시작할 때 새 값을 받습니다: `kubectl rollout restart deployment/<name>`.
- **직접 시작한 프로브나 Runner:** 서버의 릴리스에 맞는 `oneuptime/probe:<release>` 또는 `oneuptime/runner:<release>`를 받아 다시 시작하세요.

## 네트워크 밖으로 나가는 연결

설정을 바꾸지 않는 한 다음 다섯 가지 연결이 이루어집니다.

- 앱은 하루에 한 번 GitHub API(`api.github.com`)에 새 릴리스가 나왔는지 묻습니다. 또한 OneUptime이 게시한 보안 권고를 읽어, 실행 중인 버전에 영향을 주는 권고가 있으면 마스터 관리자에게 알립니다([업데이트 및 보안 확인](/docs/self-hosted/update-checks)). 이를 끄려면 Helm 차트에서는 `updateCheck.disabled: true`를, Docker Compose에서는 `config.env`에 `DISABLE_UPDATE_CHECK=true`를 설정하세요.
- 앱은 하루에 한 번 설치의 주소와 실행 중인 버전을 `oneuptime.com`에 알립니다. 이를 통해 OneUptime은 보안 문제가 있는 릴리스를 아직 실행 중인 설치를 알 수 있습니다. 사용자, 프로젝트, 모니터링 데이터에 관해서는 아무것도 보내지 않습니다. 이를 끄려면 Helm 차트에서는 `instanceCheckIn.disabled: true`를, Docker Compose에서는 `config.env`에 `DISABLE_INSTANCE_CHECK_IN=true`를 설정하세요.
- “보안 패치 및 새 릴리스에 대한 알림 받기”를 선택한 채로(처음에는 선택되어 있습니다) 가입하면, 그 사람의 이름과 이메일, 입력한 회사와 전화번호, 그리고 설치의 주소와 버전이 `oneuptime.com`으로 전송됩니다. 인터넷에 연결되지 않는 네트워크에서는 선택을 해제하세요. 위의 일일 호출을 끄면 양식에 이 항목이 더 이상 표시되지 않으며 아무것도 전송되지 않습니다.
- Kubernetes에서는 프로브가 클러스터 자체 DNS 다음에 공용 리졸버 `8.8.8.8`과 `1.1.1.1`을 사용합니다. 모든 조회를 자체 DNS에서 처리하려면 `dnsConfig.nameservers`를 `[]`로 설정하세요.
- 각 프로브는 아직 인터넷에 연결되는지 google.com, facebook.com, microsoft.com, youtube.com, apple.com에 묻습니다. 시작할 때, 10분마다, 그리고 공개 주소에 대한 검사가 실패한 뒤에 묻습니다([프로브가 인터넷 연결을 잃으면](/docs/probe/custom-probe#프로브가-인터넷-연결을-잃으면)). 이를 끄려면 Helm 차트에서는 `probes.<name>.internetAccessCheckEnabled: false`를, Docker Compose에서는 `config.env`에 `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false`를 설정하세요.

그 밖의 연결은 켤 때만 바깥으로 나가며, 각각 허용해야 할 정확한 주소를 알려 주는 페이지가 있습니다.

| 나가는 연결 | 용도 | 자세히 보기 |
| --- | --- | --- |
| 이메일(SMTP 또는 SendGrid의 API) | 알림과 초대 | [SMTP](/docs/emails/smtp) |
| Twilio | SMS와 전화 | [Twilio 연동](/docs/self-hosted/twilio-integration) |
| OneUptime의 푸시 릴레이 또는 Expo | 모바일 푸시 알림 | [푸시 알림](/docs/self-hosted/push-notifications) |
| Slack과 Microsoft Teams | 워크스페이스 알림과 작업 | [Slack 연동](/docs/self-hosted/slack-integration) |
| OpenAI, Anthropic, Microsoft Foundry 또는 직접 실행하는 모델 같은 LLM 공급자 | OneUptime AI | [LLM 공급자](/docs/ai/llm-provider) |
| `oneuptime.com` | Enterprise 라이선스 온라인 활성화 | [엔터프라이즈 에디션](/docs/self-hosted/enterprise) |
| Let's Encrypt | OneUptime이 직접 발급을 요청하는 인증서: `PROVISION_SSL=true`일 때 설치 주소용(Helm 차트에서는 `ssl.provision`)과 상태 페이지 자체 도메인용 | [상태 페이지 인증서](/docs/status-pages/branding-and-domains#ssl-인증서) |
| 인증서의 발급 기관(인증서에 적힌 주소) | 모니터가 확인하는 `https` 주소의 인증서를 취소했는지 묻기 | [SSL 인증서 모니터](/docs/monitor/ssl-certificate-monitor) |
| ClamAV 시그니처 업데이트(`database.clamav.net`에서) | 사람들이 보내는 파일의 악성 코드 검사. OneUptime에 포함된 ClamAV를 켰을 때 | [악성 코드 검사](/docs/forms/sharing-and-security#악성-코드-검사) |
| 설정한 하트비트 URL(예: OneUptime Cloud의 수신 요청 모니터 URL) | OneUptime, 그 데이터베이스나 워커가 멈췄을 때 OneUptime 밖의 누군가에게 알리기 | [OneUptime 바깥에서 지켜보기](/docs/installation/docker-compose#oneuptime-바깥에서-지켜보기) |

반대 방향의 연결, 즉 SendGrid가 수신 이메일을 전달하거나 Slack과 Microsoft Teams가 콜백하는 경우에는 인터넷에서 ingress에 접근할 수 있어야 합니다. 앱과 프로브가 어떤 사설 주소에 접근할 수 있는지는 직접 정합니다. [프라이빗 네트워크 접근](/docs/self-hosted/private-network-access)을 참고하세요.

OneUptime 로고는 OneUptime이 보내는 모든 이메일 안에 담겨 있으므로 인터넷에 연결되지 않은 네트워크에서도 표시되며, 이메일을 열어도 다른 호스트에 아무것도 요청하지 않습니다. 직접 올린 로고도 이메일 안에 담깁니다. 자체 로고는 PNG, JPEG, GIF일 때 담기고, 상태 페이지의 로고는 PNG, JPEG, GIF, WebP, SVG일 때 OneUptime이 이메일 머리글 크기에 맞는 이미지로 만들어 담습니다. 그 밖에 직접 올린 이미지는 OneUptime URL에서 표시되므로, 이 이메일을 읽는 사람이 그 주소에 접근할 수 있어야 합니다. 글자가 도형이 아닌 텍스트로 된 상태 페이지의 SVG 로고도 마찬가지입니다.

## 다음 단계

:::cards
- [Docker Compose](/docs/installation/docker-compose): 모든 구성 요소를 한 대의 머신에 설치합니다.
- [크기 산정 및 용량 계획](/docs/installation/sizing): 각 계층에 필요한 CPU, 메모리, 디스크의 양.
- [사용자 지정 프로브](/docs/probe/custom-probe): 다른 네트워크 안에서 프로브를 실행합니다.
- [엔터프라이즈 에디션](/docs/self-hosted/enterprise): Enterprise 이미지가 더하는 것과 라이선스가 동작하는 방식.
:::
