# Архитектура

Самостоятельно размещённая установка OneUptime — это несколько контейнеров: один ingress, через который входит каждый запрос, один образ приложения, который делает всю работу, зонда, выполняющие проверки ваших мониторов, и три хранилища данных. Эта страница показывает, как они связаны, что делает каждый компонент и какие соединения пересекают границу вашей сети.

```mermaid title="Самостоятельно размещённая установка OneUptime"
flowchart TB
    People["Люди и<br/>браузеры"]
    Senders["Отправители<br/>телеметрии:<br/>OpenTelemetry,<br/>Fluent Bit,<br/>syslog, агенты"]
    Targets["То, что вы<br/>мониторите:<br/>внутреннее<br/>и публичное"]
    subgraph Install["Ваша сеть"]
        direction TB
        Ingress["Ingress<br/>(Nginx, TLS)"]
        App["Приложение<br/>панели,<br/>страницы<br/>статуса,<br/>API, приём<br/>данных,<br/>фоновые задачи"]
        Runner["Глобальный Runner"]
        Probe["Зонда"]
        subgraph Data["Хранилища данных"]
            direction LR
            Postgres[("PostgreSQL<br/>конфигурация<br/>и состояние")]
            ClickHouse[("ClickHouse<br/>логи, метрики,<br/>трассировки")]
            Valkey[("Valkey<br/>кэш и<br/>очереди")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"забирать<br/>задачи,<br/>отправлять<br/>результаты"| App
    Probe -->|"получать<br/>задания,<br/>отправлять<br/>результаты"| App
    Probe -->|"HTTP, TCP, ping,<br/>DNS, SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## Что здесь показано

- Люди попадают в OneUptime через **ingress**, который завершает TLS и направляет каждый запрос в приложение: Dashboard, страницы статуса, API и все эндпоинты приёма, на которые отправляется телеметрия.
- **Приложение** читает и записывает своё состояние в PostgreSQL, хранит телеметрию в ClickHouse и использует Valkey (форк Redis 7.2 под лицензией BSD) как кэш и для очередей, которые обрабатывают его фоновые задачи.
- **Зонда** могут работать внутри вашего кластера (рекомендуется) и/или в другом месте вашей сети. Они могут мониторить:
  - Внутренние/частные сервисы за вашим межсетевым экраном.
  - Внешние/публичные ресурсы в интернете.
- Результаты зондов отправляются в приложение, ставятся в очередь в Valkey и обрабатываются фоновыми задачами в ваши хранилища данных. Зонд в другом месте вашей сети обращается к приложению через ingress, по вашему URL OneUptime.
- Телеметрию (метрики, трассировки, логи и другое) принимает то же приложение, а хранится она в ClickHouse.

> [!NOTE]
> Если вместо встроенных вы используете внешние PostgreSQL, Valkey (или Redis) либо ClickHouse, приложение подключается к вашим внешним эндпоинтам. Логическая схема остаётся прежней.

## Компоненты

| Компонент | Сервис Docker Compose | Чарт Helm | Что делает |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | Завершает TLS, обслуживает ваше имя хоста и домены страниц статуса и направляет каждый запрос в приложение. |
| Приложение | `app` | `app` | Dashboard, страницы статуса, эндпоинты API и приёма данных и, если вы их не вынесли отдельно, фоновые задачи. |
| Worker | Часть `app` | `worker` (по умолчанию выключен) | Фоновые задачи в собственных подах, чтобы тяжёлая обработка очередей никогда не конкурировала с запросами к API. |
| Critical worker | Part of `app` | `criticalWorker` (on from the medium scale profile up) | On-call paging and escalations, the probes' results, the telemetry monitors' evaluations and new incidents' follow-ups, in pods of their own, so a flood of telemetry cannot slow them. |
| Telemetry writer | Часть `app` | `telemetryWriter` (по умолчанию выключен) | Слой фиксированного размера, который выполняет каждую вставку в ClickHouse, чтобы число вставок оставалось ограниченным, как бы ни масштабировались воркеры. |
| Зонд | `probe-1` | `probes` | Выполняет проверки мониторов и отправляет результаты обратно. Каждый встроенный зонд — глобальный зонд, которым могут пользоваться все проекты. |
| Глобальный Runner | `global-runner` | `globalRunner` | [Глобальный Runner](/docs/runbooks/agents#глобальные-runner-ы): выполняет шаги JavaScript всех проектов, которые не выбирают собственный Runner, каждый в песочнице с доступом только в интернет, и исправления кода от OneUptime AI в каждом репозитории кода, который не выбирает Runner. У него собственный ключ и больше ничего от сервера. Шаги Bash, SSH и kubectl выполняются на [Runner'ах](/docs/runbooks/agents), которые вы устанавливаете там, где они должны работать. |
| PostgreSQL | `postgres` | `postgresql` или `postgresOperator.cnpg` | Проекты, мониторы, инциденты, пользователи и все прочие настройки и состояния. |
| ClickHouse | `clickhouse` | `clickhouse` или `clickhouseOperator.altinity` | Логи, метрики, трассировки, исключения, профили и логи мониторов. |
| Valkey | `valkey` | `valkey` | Кэш, очереди задач и краткоживущее состояние, например ожидающие квитанции push. |
| ClamAV | `clamav` | `clamav` (по умолчанию выключен) | Проверяет файлы, которые присылают люди, на вредоносное ПО до их сохранения. Работает, только если вы его включите: `COMPOSE_PROFILES=clamav` в Docker Compose, `clamav.enabled` в Helm. |

Все роли приложения — один и тот же образ: Docker Compose запускает их в одном контейнере `app`, а чарт Helm может запускать worker и telemetry writer как отдельные развёртывания. О том, как подобрать размер каждого слоя, см. [Подбор размеров и планирование мощностей](/docs/installation/sizing).

## Соединения за пределы вашей сети

Четыре соединения устанавливаются, пока вы не измените настройку:

- Раз в день приложение спрашивает API GitHub (`api.github.com`), не вышел ли более новый выпуск. Оно также читает бюллетени безопасности, опубликованные OneUptime, чтобы ваши главные администраторы узнавали, когда какой-либо из них затрагивает версию, которая у вас работает ([Проверки обновлений и безопасности](/docs/self-hosted/update-checks)). Чтобы отключить это, задайте `updateCheck.disabled: true` в чарте Helm или `DISABLE_UPDATE_CHECK=true` в `config.env` в Docker Compose.
- Раз в день приложение сообщает `oneuptime.com` адрес вашей установки и версию, на которой она работает, чтобы OneUptime знал, какие установки всё ещё работают на выпуске с проблемой безопасности. Ничего о ваших пользователях, проектах или данных мониторинга не отправляется. Чтобы отключить это, задайте `instanceCheckIn.disabled: true` в чарте Helm или `DISABLE_INSTANCE_CHECK_IN=true` в `config.env` в Docker Compose.
- Регистрация с отмеченным пунктом «Уведомлять меня о патчах безопасности и новых выпусках» (так он отмечен изначально) отправляет на `oneuptime.com` имя и адрес электронной почты человека, указанные им компанию и номер телефона, а также адрес и версию вашей установки. В сети без доступа к интернету снимите эту отметку. Если ежедневный вызов, описанный выше, отключён, форма больше не предлагает этот пункт и ничего не отправляется.
- В Kubernetes зонда после собственного DNS вашего кластера обращаются к публичным резолверам `8.8.8.8` и `1.1.1.1`. Задайте `dnsConfig.nameservers` равным `[]`, чтобы все запросы оставались в вашем собственном DNS.

Всё остальное выходит наружу, только когда вы это включите, и для каждого есть страница с точными адресами, которые нужно разрешить:

| Исходящее соединение | Для чего | Подробнее |
| --- | --- | --- |
| Почта (SMTP или API SendGrid) | Уведомления и приглашения | [SMTP](/docs/emails/smtp) |
| Twilio | SMS и телефонные звонки | [Интеграция с Twilio](/docs/self-hosted/twilio-integration) |
| Push-ретранслятор OneUptime или Expo | Мобильные push-уведомления | [Push-уведомления](/docs/self-hosted/push-notifications) |
| Slack и Microsoft Teams | Уведомления и действия в рабочем пространстве | [Интеграция со Slack](/docs/self-hosted/slack-integration) |
| Поставщик LLM, например OpenAI, Anthropic, Microsoft Foundry или модель, которую вы запускаете сами | OneUptime AI | [Поставщики LLM](/docs/ai/llm-provider) |
| `oneuptime.com` | Онлайн-активация лицензии Enterprise | [Редакция Enterprise](/docs/self-hosted/enterprise) |
| Let's Encrypt | Сертификаты, которые OneUptime заказывает сам: для адреса вашей установки при `PROVISION_SSL=true` (`ssl.provision` в чарте Helm) и для собственных доменов страниц статуса | [Сертификаты страниц статуса](/docs/status-pages/branding-and-domains#ssl-сертификаты) |
| Обновления сигнатур ClamAV с `database.clamav.net` | Проверка присланных файлов на вредоносные программы, когда вы включите ClamAV, поставляемый с OneUptime | [Проверка на вредоносные программы](/docs/forms/sharing-and-security#проверка-на-вредоносные-программы) |

Соединениям в обратную сторону — SendGrid доставляет входящую почту, Slack и Microsoft Teams делают обратные вызовы — нужно, чтобы ingress был доступен из интернета. Какие частные адреса могут достигать приложение и зонда, решаете вы: см. [Доступ к частной сети](/docs/self-hosted/private-network-access).

Логотип OneUptime передаётся внутри каждого письма, которое отправляет OneUptime, поэтому он виден даже в сети без доступа к интернету, а при открытии письма у других хостов ничего не запрашивается. Логотип, который вы загружаете сами, тоже передаётся внутри письма: ваш собственный логотип, если это PNG, JPEG или GIF, и логотип страницы статуса, если это PNG, JPEG, GIF, WebP или SVG, — из него OneUptime делает изображение по размеру шапки письма. Любые другие изображения, которые вы загружаете, показываются с вашего URL OneUptime, поэтому читатели этих писем должны иметь к нему доступ; так же показывается и SVG-логотип страницы статуса, в котором слова записаны текстом, а не фигурами.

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

## Дальнейшие шаги

:::cards
- [Docker Compose](/docs/installation/docker-compose): Установите все компоненты на одну машину.
- [Подбор размеров и планирование мощностей](/docs/installation/sizing): Сколько CPU, памяти и диска нужно каждому слою.
- [Собственные зонды](/docs/probe/custom-probe): Запустите зонд внутри другой сети.
- [Редакция Enterprise](/docs/self-hosted/enterprise): Что добавляют образы Enterprise и как устроено лицензирование.
:::
## Next steps

:::cards
- [Docker Compose](/docs/installation/docker-compose): Install every component on one machine.
- [Sizing & Capacity Planning](/docs/installation/sizing): How much CPU, memory and disk each tier needs.
- [Custom Probes](/docs/probe/custom-probe): Run a probe inside another network.
- [Enterprise Edition](/docs/self-hosted/enterprise): What the Enterprise images add, and how licensing works.
:::

