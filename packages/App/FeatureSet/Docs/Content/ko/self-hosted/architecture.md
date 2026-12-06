# 아키텍처

자체 호스팅한 OneUptime 설치는 몇 개의 컨테이너로 이루어집니다. 모든 요청이 들어오는 ingress 하나, 일을 처리하는 앱 이미지 하나, 모니터의 검사를 실행하는 프로브, 그리고 세 개의 데이터 저장소입니다. 이 페이지는 이들이 어떻게 맞물리는지, 각각 무엇을 하는지, 어떤 연결이 네트워크 경계를 넘는지 보여 줍니다.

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
            Postgres[("PostgreSQL<br/>구성<br/>및 상태")]
            ClickHouse[("ClickHouse<br/>로그, 메트릭,<br/>트레이스")]
            Valkey[("Valkey<br/>캐시와<br/>큐")]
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
- **앱**은 상태를 PostgreSQL에 읽고 쓰며, 텔레메트리를 ClickHouse에 보관하고, 캐시와 백그라운드 작업이 처리하는 큐에 Valkey(Redis 7.2의 BSD 라이선스 포크)를 사용합니다.
- **프로브**는 클러스터 안(권장) 및/또는 네트워크의 다른 곳에서 실행할 수 있습니다. 프로브가 모니터링할 수 있는 것은 다음과 같습니다.
  - 방화벽 뒤의 내부/비공개 서비스.
  - 인터넷의 외부/공개 리소스.
- 프로브 결과는 앱으로 보내져 Valkey의 큐에 들어가고, 백그라운드 작업이 처리해 데이터 저장소에 기록합니다. 네트워크의 다른 곳에 있는 프로브는 ingress를 거쳐 OneUptime URL로 앱에 닿습니다.
- 텔레메트리(메트릭, 트레이스, 로그 등)는 같은 앱이 수집해 ClickHouse에 저장합니다.

> [!NOTE]
> 기본 제공되는 것 대신 외부 PostgreSQL, Valkey(또는 Redis), ClickHouse를 사용하면 앱은 대신 외부 엔드포인트에 연결합니다. 논리적인 흐름은 같습니다.

## 구성 요소

| 구성 요소 | Docker Compose 서비스 | Helm 차트 | 하는 일 |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | TLS를 종료하고, 호스트 이름과 상태 페이지 도메인을 제공하며, 모든 요청을 앱으로 보냅니다. |
| 앱 | `app` | `app` | Dashboard, 상태 페이지, API와 수집 엔드포인트, 그리고 따로 분리하지 않는 한 백그라운드 작업까지 맡습니다. |
| Worker | `app`의 일부 | `worker`(기본값은 꺼짐) | 백그라운드 작업을 별도의 파드에서 실행해, 무거운 큐 처리가 API 요청과 경쟁하지 않게 합니다. |
| Critical worker | Part of `app` | `criticalWorker` (on from the medium scale profile up) | On-call paging and escalations, the probes' results, the telemetry monitors' evaluations and new incidents' follow-ups, in pods of their own, so a flood of telemetry cannot slow them. |
| Telemetry writer | `app`의 일부 | `telemetryWriter`(기본값은 꺼짐) | 모든 ClickHouse 삽입을 수행하는 고정 크기 계층으로, 워커가 얼마나 확장되든 삽입이 일정한 한도에 머물게 합니다. |
| 프로브 | `probe-1` | `probes` | 모니터 검사를 실행하고 결과를 돌려보냅니다. 기본 제공되는 프로브는 모두 모든 프로젝트가 쓸 수 있는 글로벌 프로브입니다. |
| 글로벌 Runner | `global-runner` | `globalRunner` | [글로벌 Runner](/docs/runbooks/agents#글로벌-runner)입니다. 자체 Runner를 고르지 않은 모든 프로젝트의 JavaScript 단계를 각각 인터넷에만 접근할 수 있는 샌드박스에서 실행하고, Runner를 고르지 않은 모든 코드 저장소에서 OneUptime AI의 코드 수정을 실행합니다. 자체 키를 가지며 서버의 다른 것은 아무것도 갖지 않습니다. Bash, SSH, kubectl 단계는 실행되어야 할 곳에 설치한 [Runner](/docs/runbooks/agents)에서 실행됩니다. |
| PostgreSQL | `postgres` | `postgresql` 또는 `postgresOperator.cnpg` | 프로젝트, 모니터, 인시던트, 사용자와 그 밖의 모든 설정과 상태. |
| ClickHouse | `clickhouse` | `clickhouse` 또는 `clickhouseOperator.altinity` | 로그, 메트릭, 트레이스, 예외, 프로파일, 모니터 로그. |
| Valkey | `valkey` | `valkey` | 캐시, 작업 큐, 그리고 대기 중인 푸시 수신 확인 같은 수명이 짧은 상태. |
| ClamAV | `clamav` | `clamav`(기본값은 꺼짐) | 사람들이 보낸 파일을 저장하기 전에 악성코드가 있는지 검사합니다. 켰을 때만 실행됩니다. Docker Compose에서는 `COMPOSE_PROFILES=clamav`, Helm에서는 `clamav.enabled`입니다. |

앱의 모든 역할은 같은 이미지입니다. Docker Compose는 이들을 하나의 `app` 컨테이너에서 실행하고, Helm 차트는 worker와 telemetry writer를 각각 별도의 배포로 실행할 수 있습니다. 각 계층의 크기를 정하는 방법은 [크기 산정 및 용량 계획](/docs/installation/sizing)을 참고하세요.

## 네트워크 밖으로 나가는 연결

설정을 바꾸지 않는 한 다음 네 가지 연결이 이루어집니다.

- 앱은 하루에 한 번 GitHub API(`api.github.com`)에 새 릴리스가 나왔는지 묻습니다. 또한 OneUptime이 게시한 보안 권고를 읽어, 실행 중인 버전에 영향을 주는 권고가 있으면 마스터 관리자에게 알립니다([업데이트 및 보안 확인](/docs/self-hosted/update-checks)). 이를 끄려면 Helm 차트에서는 `updateCheck.disabled: true`를, Docker Compose에서는 `config.env`에 `DISABLE_UPDATE_CHECK=true`를 설정하세요.
- 앱은 하루에 한 번 설치의 주소와 실행 중인 버전을 `oneuptime.com`에 알립니다. 이를 통해 OneUptime은 보안 문제가 있는 릴리스를 아직 실행 중인 설치를 알 수 있습니다. 사용자, 프로젝트, 모니터링 데이터에 관해서는 아무것도 보내지 않습니다. 이를 끄려면 Helm 차트에서는 `instanceCheckIn.disabled: true`를, Docker Compose에서는 `config.env`에 `DISABLE_INSTANCE_CHECK_IN=true`를 설정하세요.
- “보안 패치 및 새 릴리스에 대한 알림 받기”를 선택한 채로(처음에는 선택되어 있습니다) 가입하면, 그 사람의 이름과 이메일, 입력한 회사와 전화번호, 그리고 설치의 주소와 버전이 `oneuptime.com`으로 전송됩니다. 인터넷에 연결되지 않는 네트워크에서는 선택을 해제하세요. 위의 일일 호출을 끄면 양식에 이 항목이 더 이상 표시되지 않으며 아무것도 전송되지 않습니다.
- Kubernetes에서는 프로브가 클러스터 자체 DNS 다음에 공용 리졸버 `8.8.8.8`과 `1.1.1.1`을 사용합니다. 모든 조회를 자체 DNS에서 처리하려면 `dnsConfig.nameservers`를 `[]`로 설정하세요.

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
| ClamAV 시그니처 업데이트(`database.clamav.net`에서) | 사람들이 보내는 파일의 악성 코드 검사. OneUptime에 포함된 ClamAV를 켰을 때 | [악성 코드 검사](/docs/forms/sharing-and-security#악성-코드-검사) |

반대 방향의 연결, 즉 SendGrid가 수신 이메일을 전달하거나 Slack과 Microsoft Teams가 콜백하는 경우에는 인터넷에서 ingress에 접근할 수 있어야 합니다. 앱과 프로브가 어떤 사설 주소에 접근할 수 있는지는 직접 정합니다. [프라이빗 네트워크 접근](/docs/self-hosted/private-network-access)을 참고하세요.

OneUptime 로고는 OneUptime이 보내는 모든 이메일 안에 담겨 있으므로 인터넷에 연결되지 않은 네트워크에서도 표시되며, 이메일을 열어도 다른 호스트에 아무것도 요청하지 않습니다. 직접 올린 로고도 이메일 안에 담깁니다. 자체 로고는 PNG, JPEG, GIF일 때 담기고, 상태 페이지의 로고는 PNG, JPEG, GIF, WebP, SVG일 때 OneUptime이 이메일 머리글 크기에 맞는 이미지로 만들어 담습니다. 그 밖에 직접 올린 이미지는 OneUptime URL에서 표시되므로, 이 이메일을 읽는 사람이 그 주소에 접근할 수 있어야 합니다. 글자가 도형이 아닌 텍스트로 된 상태 페이지의 SVG 로고도 마찬가지입니다.

### When no server works the queues

When no server takes jobs from a queue, its jobs wait and none runs, yet the queue looks calm: a scheduled job stays in the queue's delayed set until a worker asks for it, so nothing counts as waiting. The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name such queues, as something to fix when on-call paging or notifications are among them. They also say when a queue's scheduled jobs are more than five minutes late though a worker is connected, and when OneUptime's own checks, which send master admins their alerts and capacity emails, have not run for 15 minutes.

To have a server work the queues again:

- **Docker Compose:** set `DISABLE_QUEUE_WORKERS=false` in `config.env`, so the `app` container works them. Or keep the `worker` containers: put `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` and `COMPOSE_PROFILES=worker` in `config.env`, so `npm start` and `npm run update` keep them. Then run `npm start`. If the `worker` containers run, read their log with `npm run logs --services=worker`.
- **Kubernetes:** see why the worker pods take no jobs:

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  Pods that keep restarting are often short of memory: raise `worker.resources`, then run `helm upgrade`.

When the queues are the ones `WORKER_QUEUES=-critical` leaves to the critical workers (`WorkerCritical`, `MonitorIngest`, `TelemetryMonitorEvaluation` and `RecordCreatedFollowUp`), the fix names the critical workers instead. On Docker Compose, check that `COMPOSE_PROFILES` names `critical-worker`, run `npm start`, and read their log with `npm run logs --services=critical-worker`: the jobs of those queues say there why they fail. On Kubernetes, see why the `<release>-critical-worker` pods take no jobs the same way, and in their log why the jobs of those queues fail; raise `criticalWorker.resources` for pods that keep restarting. When the critical workers fall behind, OneUptime Health names `CRITICAL_WORKER_REPLICAS` on Docker Compose, and `criticalWorker.keda.maxReplicas` or `criticalWorker.replicaCount` on Kubernetes.

Some managed Valkey and Redis services do not answer `CLIENT LIST`. There OneUptime cannot count the workers, and says so rather than call the queues healthy: the top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name **Queue workers** as a check that could not run, and the Background Queues page shows their workers as unknown. A queue whose scheduled jobs are late is still named.

### When a scheduled job stops or keeps failing

OneUptime runs some 280 scheduled jobs on these queues: on-call escalations, heartbeat checks, retention, certificate renewal and, on the Enterprise Edition, backups. Each run records in Valkey when it started, how long it took and how it ended, whether or not you send OneUptime's own telemetry anywhere. **Admin Dashboard > OneUptime Health > Scheduled Jobs** lists every job, on every edition, with its schedule, its last run, how that ended, and how many runs in a row failed.

The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name:

- a job that has not started for three of its intervals: its schedule may be gone from Valkey. A job on a queue no server works is left to that queue's finding, above.
- a job whose last three runs failed or ran out of time, with its last error. A run that fails is not run again: the job's next scheduled run is the retry.
- a job whose last three runs were skipped because its previous run was still going: a run takes longer than the job's schedule allows, so the job runs less often than its schedule says.

A job that has not started, or keeps failing, is something to fix when it is an on-call, escalation or heartbeat job, and worth a look otherwise. A job that is skipped is worth a look. A job its dispatcher runs only when it has work, such as an owner notification job, is never said not to run: its dispatcher is. On a new install, or after a Valkey restart that lost its data, a job with no run recorded is not named until three of its intervals have passed.

A job that stopped runs again once its schedule is back: each server that works the queues puts its schedules back as it starts, when its connection to Valkey comes back, and within two minutes of Valkey losing one while it runs, to a `FLUSHALL`, to eviction when its `maxmemory-policy` is not `noeviction`, or to a removal in the queue dashboard. It logs each schedule it puts back as an error, with `was missing from Valkey and was added again`. To see why a job fails, read the log of those servers for the job's name:

- **Docker Compose:** `npm run logs --services=app`, or `npm run logs --services=worker` when the `worker` containers work the queues.
- **Kubernetes:** `kubectl logs deploy/<release>-app`, or `kubectl logs deploy/<release>-worker` when `worker.enabled` is set.

### When background jobs keep failing

Each background job that fails for good, after its last try, is counted in Valkey by its queue and its name, with the first line of its last error, secrets taken out. A job that removes itself when done, such as a follow-up of a monitor's status change, leaves no failed job behind, and is counted too. A job's data is never kept. A run that stops at its time limit and returns within its grace is not a failure.

The first page of **OneUptime Health** lists, on every edition, the background jobs that failed in the last hour: how many times each failed in the last 15 minutes and in the hour, when it first and last failed, and why it last failed. When 10 or more jobs of one queue failed in the last 15 minutes, the top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` name that queue, the job that failed last and its error, as worth a look. On the Enterprise Edition, **Admin Dashboard > OneUptime Health > Background Queues** shows that queue as failing, and a queue with fewer failures in the last hour with how many. The failed jobs a queue keeps, however old, no longer make it red.

To see why the jobs fail, read the error the list shows, then the log of the servers that work the queues, with the commands above: each failure is logged as `Queue job failed`, with the job's name. Fix what the error names, often a mail server, a webhook or another service that refuses OneUptime. Once the jobs stop failing, the counts fall as the hour passes.

Once you have fixed it, run the failed jobs again. A job in the list whose queue keeps its failed jobs has **Retry**, which runs each failed job of it once more, and **Discard**, which removes them with their data once you confirm. Both act on every failed job of it the queue keeps, however old. A job that removes itself when done keeps no failed job, so it has neither. On the Enterprise Edition, **View failures** beside a queue on **Background Queues** shows its failed jobs, with **Retry All** and **Discard All**. Only a master admin can use them, and **Admin Dashboard > OneUptime Health > Instance Logs** records each use: who, which queue and job, and how many jobs. You no longer need the queue dashboard (`ENABLE_QUEUE_DASHBOARD`) for this.

### When audit log entries could not be stored

A worker stores each audit log entry in ClickHouse. When ClickHouse refuses the insert, the job that holds the entry is tried again for about a day. A job that still fails is kept with the audit log's failed jobs, the latest 10,000 of them, however old: restarts, deploys and new workers no longer remove them. Its entries are stored nowhere else.

While the audit log keeps any, the top of **OneUptime Health** and `npm run doctor` say so, with how many entries at least: each job holds one entry or more. Once ClickHouse accepts inserts again, for example once its disk has room, choose **Retry** under that finding on the first page of **OneUptime Health**. Each job runs once more, and its entries show in the audit log once a worker stores them, timed when they are stored. On the Enterprise Edition, so does **Retry All** in the failures of the `AuditLogWrite` queue on **Background Queues**. **Discard** removes the entries for good. Only a master admin can do either, and **Admin Dashboard > OneUptime Health > Instance Logs** records each use.

### When a process keeps restarting

Every OneUptime server process (the app, and the worker, ingest and telemetry writer where they run apart) reports to Valkey every 10 seconds: its version, its memory, and how long its event loop was blocked. **Admin Dashboard > OneUptime Health > Processes** lists them, on every edition, with how each run of the last 24 hours ended: stopped, ended without a clean shutdown, crashed, or failed to start with the first line of its error. A failed start stays listed for a day, so you can still read why after you have fixed it.

The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` say when:

- a container or pod restarted 3 times or more in an hour after runs that ended without a clean shutdown, crashed or failed to start. From 10 times, it is something to fix. A rolling upgrade, a scale-out and `docker compose restart` are not counted: they stop each process cleanly, or start new pods;
- a process used more than 90% of its heap in each of its last three reports;
- a process's event loop was blocked for a second or more in each of its last three reports;
- no process of a role has reported for a while, and the last ones did not stop cleanly.

A run that ended without a clean shutdown was killed: most often for running out of memory, sometimes for a failed health check or a lost node. When it last used 90% or more of its memory, OneUptime says it probably ran out. To give a process more memory:

- **Docker Compose:** raise `APP_NODE_MAX_HEAP_MB` in `config.env` (`WORKER_NODE_MAX_HEAP_MB` or `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` for those containers), then run `npm start`. On a small server, run the low-RAM override instead: `COMPOSE_FILE=docker-compose.yml:docker-compose.low-ram.yml npm start`. Read what a container logged before it stopped with `docker compose logs app`.
- **Kubernetes:** raise `app.nodeMaxHeapMb` and `app.resources.limits.memory` in your values (the same under `worker`, `telemetryWriter` or `ingest` for those pods), then run `helm upgrade`. Read what a pod logged before its last restart with `kubectl logs --previous <pod>`.

With Valkey down, the page cannot list the processes, and OneUptime Health lists them among the checks it could not run.

### When parts of OneUptime run different releases or settings

After an upgrade, a part of OneUptime that did not follow it keeps running the old release: a new pod that cannot pull its image leaves the old one serving, a worker pinned to an older tag, a container that was not recreated, a global probe or Runner you started yourself. **Admin Dashboard > OneUptime Health > Versions** lists, on every edition, this server's release, build and edition, every server process, every global probe and its replicas, every global Runner, and the version PostgreSQL, ClickHouse and Valkey each report. A part on another release than the server is marked, with how to update it.

Each server process also reports what it reads of its own settings. The top of **OneUptime Health**, `npm run doctor` and `HelmChart/Public/diagnose.sh` say when:

- server processes have run different versions side by side for more than 10 minutes, naming the roles and hosts on each version. A rolling upgrade replaces its pods within minutes and is not reported;
- a setting every process must share differs between them for more than 10 minutes: `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `DATABASE_NAME`, `CLICKHOUSE_DATABASE`, `HOST` and `HTTP_PROTOCOL`, and `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` between the app, ingest and worker processes. The finding names the setting and the processes on each side, never a value. Each process compares a keyed fingerprint, never the value or a plain hash of it, and the fingerprints never leave the server;
- `NODE_TLS_REJECT_UNAUTHORIZED=0`, or a shipped `ENCRYPTION_SECRET`, is set in some processes and not others, naming them, whichever process answers;
- a setting has an invalid value in any process, naming the roles that use its default instead, such as `DATABASE_MAX_OPEN_CONNECTIONS (worker)`;
- a connected global probe runs a release a minor version or more away from the server's, after the server's release has run for 10 minutes, or its replicas have run different releases side by side for 10 minutes. Pre-release and test builds of the server are not compared.

To bring every part to one release and the same settings:

- **Docker Compose:** set each setting once in `config.env`, take it out of any `docker-compose.override.yml` that sets it for one service, and run `npm start`. It recreates every container on the release `config.env` names (`APP_TAG`). `npm run update` also updates the probes and the Runner Docker Compose runs.
- **Kubernetes:** set each setting once for every component in your values, not in one component's `extraEnv`, and run `helm upgrade`. When new pods do not replace the old ones, `kubectl rollout status deployment/<name>` and `kubectl describe pod <pod>` show why. Pods that kept an old value of a Secret you changed take the new one when they restart: `kubectl rollout restart deployment/<name>`.
- **A probe or Runner you started yourself:** pull `oneuptime/probe:<release>` or `oneuptime/runner:<release>` for the server's release, and start it again.

## 다음 단계

:::cards
- [Docker Compose](/docs/installation/docker-compose): 모든 구성 요소를 한 대의 머신에 설치합니다.
- [크기 산정 및 용량 계획](/docs/installation/sizing): 각 계층에 필요한 CPU, 메모리, 디스크의 양.
- [사용자 지정 프로브](/docs/probe/custom-probe): 다른 네트워크 안에서 프로브를 실행합니다.
- [엔터프라이즈 에디션](/docs/self-hosted/enterprise): Enterprise 이미지가 더하는 것과 라이선스가 동작하는 방식.
:::
## Next steps

:::cards
- [Docker Compose](/docs/installation/docker-compose): Install every component on one machine.
- [Sizing & Capacity Planning](/docs/installation/sizing): How much CPU, memory and disk each tier needs.
- [Custom Probes](/docs/probe/custom-probe): Run a probe inside another network.
- [Enterprise Edition](/docs/self-hosted/enterprise): What the Enterprise images add, and how licensing works.
:::

