# معماری

یک نصب خودمیزبان OneUptime از چند کانتینر تشکیل می‌شود: یک ingress که هر درخواستی از آن وارد می‌شود، یک ایمیج برنامه که کار را انجام می‌دهد، پراب‌هایی که بررسی‌های مانیتورهای شما را اجرا می‌کنند، و سه مخزن داده. این صفحه نشان می‌دهد این‌ها چطور کنار هم قرار می‌گیرند، هر کدام چه می‌کند و کدام اتصال‌ها از مرز شبکهٔ شما عبور می‌کنند.

```mermaid title="یک نصب خودمیزبان OneUptime"
flowchart TB
    People["افراد و<br/>مرورگرها"]
    Senders["فرستندگان<br/>تله‌متری:<br/>OpenTelemetry،<br/>Fluent Bit،<br/>syslog،<br/>عامل‌ها"]
    Targets["آنچه پایش<br/>می‌کنید:<br/>داخلی و عمومی"]
    subgraph Install["شبکهٔ شما"]
        direction TB
        Ingress["Ingress<br/>(Nginx، TLS)"]
        App["برنامه<br/>داشبوردها،<br/>صفحه‌های<br/>وضعیت،<br/>API، دریافت<br/>داده، کارهای<br/>پس‌زمینه"]
        Runner["Runner سراسری"]
        Probe["پراب‌ها"]
        subgraph Data["مخزن‌های داده"]
            direction LR
            Postgres[("PostgreSQL<br/>پیکربندی<br/>و وضعیت")]
            ClickHouse[("ClickHouse<br/>لاگ‌ها،<br/>متریک‌ها،<br/>ردها")]
            Valkey[("Valkey<br/>کش و<br/>صف‌ها")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"برداشتن کارها،<br/>فرستادن نتایج"| App
    Probe -->|"گرفتن کار،<br/>فرستادن نتایج"| App
    Probe -->|"HTTP، TCP، ping،<br/>DNS، SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## این نمودار چه نشان می‌دهد

- افراد از راه **ingress** به OneUptime می‌رسند، که TLS را پایان می‌دهد و هر درخواست را به برنامه می‌فرستد: Dashboard، صفحه‌های وضعیت، API، و هر نقطهٔ دریافتی که تله‌متری به آن فرستاده می‌شود.
- **برنامه** وضعیت خود را در PostgreSQL می‌خواند و می‌نویسد، تله‌متری را در ClickHouse نگه می‌دارد، و از Valkey (انشعاب دارای پروانهٔ BSD از Redis 7.2) برای کش و برای صف‌هایی که کارهای پس‌زمینه‌اش پردازش می‌کنند استفاده می‌کند.
- **پراب‌ها** می‌توانند درون کلاستر شما (توصیه می‌شود) و/یا جای دیگری در شبکهٔ شما اجرا شوند. آن‌ها می‌توانند این‌ها را پایش کنند:
  - سرویس‌های داخلی/خصوصی پشت دیوار آتش شما.
  - منابع خارجی/عمومی در اینترنت.
- نتایج پراب‌ها به برنامه فرستاده می‌شوند، در Valkey به صف می‌روند و کارهای پس‌زمینه آن‌ها را پردازش می‌کنند و در مخزن‌های داده‌تان می‌نویسند. پرابی که جای دیگری در شبکهٔ شماست، از راه ingress و با نشانی OneUptime شما به برنامه می‌رسد.
- تله‌متری (متریک‌ها، ردها، لاگ‌ها و بیشتر) را همان برنامه دریافت می‌کند و در ClickHouse ذخیره می‌شود.

> [!NOTE]
> اگر به‌جای نمونه‌های داخلی از PostgreSQL، Valkey (یا Redis) یا ClickHouse خارجی استفاده کنید، برنامه به‌جای آن‌ها به نقطه‌های پایانی خارجی شما وصل می‌شود. جریان منطقی همان می‌ماند.

## اجزا

| جزء | سرویس Docker Compose | چارت Helm | چه می‌کند |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | TLS را پایان می‌دهد، نام میزبان و دامنه‌های صفحه‌های وضعیت شما را سرو می‌کند و هر درخواست را به برنامه می‌فرستد. |
| برنامه | `app` | `app` | Dashboard، صفحه‌های وضعیت، نقطه‌های پایانی API و دریافت داده، و اگر جدایشان نکنید، کارهای پس‌زمینه. |
| Worker | بخشی از `app` | `worker` (به‌طور پیش‌فرض خاموش) | کارهای پس‌زمینه در پادهای جداگانهٔ خودشان، تا پردازش سنگین صف هرگز با درخواست‌های API رقابت نکند. |
| Critical worker | Part of `app` | `criticalWorker` (on from the medium scale profile up) | On-call paging and escalations, the probes' results, the telemetry monitors' evaluations and new incidents' follow-ups, in pods of their own, so a flood of telemetry cannot slow them. |
| Telemetry writer | بخشی از `app` | `telemetryWriter` (به‌طور پیش‌فرض خاموش) | لایه‌ای با اندازهٔ ثابت که هر درج در ClickHouse را انجام می‌دهد، تا درج‌ها هر قدر هم workerها مقیاس بگیرند محدود بمانند. |
| پراب | `probe-1` | `probes` | بررسی‌های مانیتور را اجرا می‌کند و نتایج را برمی‌گرداند. هر پراب همراه، یک پراب سراسری است که همهٔ پروژه‌ها می‌توانند از آن استفاده کنند. |
| Runner سراسری | `global-runner` | `globalRunner` | یک [Runner سراسری](/docs/runbooks/agents#runnerهای-سراسری): گام‌های JavaScript هر پروژه‌ای را که Runner خودش را انتخاب نکند اجرا می‌کند، هر کدام در سندباکسی که فقط به اینترنت می‌رسد، و اصلاح‌های کد OneUptime AI را در هر مخزن کدی که Runnerی انتخاب نکند. کلید خودش را دارد و هیچ چیز دیگری از سرور ندارد. گام‌های Bash، SSH و kubectl روی [Runnerهایی](/docs/runbooks/agents) اجرا می‌شوند که خودتان همان جایی نصب می‌کنید که باید اجرا شوند. |
| PostgreSQL | `postgres` | `postgresql`، یا `postgresOperator.cnpg` | پروژه‌ها، مانیتورها، حادثه‌ها، کاربران و هر تنظیم و وضعیت دیگر. |
| ClickHouse | `clickhouse` | `clickhouse`، یا `clickhouseOperator.altinity` | لاگ‌ها، متریک‌ها، ردها، استثناها، پروفایل‌ها و لاگ‌های مانیتور. |
| Valkey | `valkey` | `valkey` | کش، صف‌های کار و وضعیت کوتاه‌مدت، مانند رسیدهای پوش در انتظار. |
| ClamAV | `clamav` | `clamav` (به‌طور پیش‌فرض خاموش) | فایل‌هایی را که افراد می‌فرستند پیش از ذخیره برای بدافزار بررسی می‌کند. فقط وقتی اجرا می‌شود که آن را روشن کنید: `COMPOSE_PROFILES=clamav` با Docker Compose، `clamav.enabled` با Helm. |

همهٔ نقش‌های برنامه یک ایمیج‌اند: Docker Compose آن‌ها را در یک کانتینر `app` اجرا می‌کند، و چارت Helm می‌تواند worker و telemetry writer را به‌صورت استقرارهای جداگانه اجرا کند. برای تعیین اندازهٔ هر لایه، [اندازه‌گذاری و برنامه‌ریزی ظرفیت](/docs/installation/sizing) را ببینید.

## اتصال‌های رو به بیرون از شبکهٔ شما

چهار اتصال برقرار می‌شوند، مگر اینکه تنظیمی را تغییر دهید:

- برنامه روزی یک بار از API سرویس GitHub (`api.github.com`) می‌پرسد که آیا نسخهٔ تازه‌تری منتشر شده است. همچنین اطلاعیه‌های امنیتی‌ای را که OneUptime منتشر کرده می‌خواند، تا وقتی یکی از آن‌ها بر نسخه‌ای که اجرا می‌کنید اثر بگذارد، به مدیران اصلی شما خبر داده شود ([بررسی‌های به‌روزرسانی و امنیت](/docs/self-hosted/update-checks)). برای خاموش کردن آن، در چارت Helm مقدار `updateCheck.disabled: true` را، یا در Docker Compose مقدار `DISABLE_UPDATE_CHECK=true` را در `config.env` تنظیم کنید.
- برنامه روزی یک بار نشانی نصب شما و نسخه‌ای را که اجرا می‌کند به `oneuptime.com` اعلام می‌کند، تا OneUptime بداند کدام نصب‌ها هنوز نسخه‌ای با مشکل امنیتی را اجرا می‌کنند. هیچ چیزی دربارهٔ کاربران، پروژه‌ها یا دادهٔ پایش شما فرستاده نمی‌شود. برای خاموش کردن آن، در چارت Helm مقدار `instanceCheckIn.disabled: true` را، یا در Docker Compose مقدار `DISABLE_INSTANCE_CHECK_IN=true` را در `config.env` تنظیم کنید.
- ثبت‌نام با گزینهٔ «مرا از وصله‌های امنیتی و نسخه‌های جدید مطلع کن» در حالت تیک‌خورده، که در ابتدا همین‌طور است، نام و ایمیل آن شخص، هر شرکت و شماره تلفنی که داده باشد، و نشانی و نسخهٔ نصب شما را به `oneuptime.com` می‌فرستد. در شبکه‌ای بدون دسترسی به اینترنت، تیک آن را بردارید. با خاموش بودن تماس روزانهٔ بالا، فرم دیگر این گزینه را نشان نمی‌دهد و چیزی فرستاده نمی‌شود.
- در Kubernetes، پراب‌ها پس از DNS خود کلاستر شما به سرورهای نام عمومی `8.8.8.8` و `1.1.1.1` روی می‌آورند. مقدار `dnsConfig.nameservers` را `[]` بگذارید تا همهٔ جست‌وجوها روی DNS خود شما بمانند.

هر چیز دیگری فقط وقتی به بیرون وصل می‌شود که آن را روشن کنید، و هر کدام صفحه‌ای دارد که نشانی‌های دقیقی را که باید مجاز کنید نام می‌برد:

| اتصال خروجی | برای چه | بیشتر بخوانید |
| --- | --- | --- |
| ایمیل (SMTP، یا API سرویس SendGrid) | اعلان‌ها و دعوت‌نامه‌ها | [SMTP](/docs/emails/smtp) |
| Twilio | پیامک و تماس تلفنی | [یکپارچه‌سازی Twilio](/docs/self-hosted/twilio-integration) |
| رلهٔ پوش OneUptime، یا Expo | اعلان‌های پوش موبایل | [اعلان‌های پوش](/docs/self-hosted/push-notifications) |
| Slack و Microsoft Teams | اعلان‌ها و کنش‌های فضای کاری | [یکپارچه‌سازی Slack](/docs/self-hosted/slack-integration) |
| یک ارائه‌دهندهٔ LLM، مانند OpenAI، Anthropic، Microsoft Foundry یا مدلی که خودتان اجرا می‌کنید | OneUptime AI | [ارائه‌دهندگان LLM](/docs/ai/llm-provider) |
| `oneuptime.com` | فعال‌سازی آنلاین پروانهٔ Enterprise | [نسخه سازمانی](/docs/self-hosted/enterprise) |
| Let's Encrypt | گواهی‌هایی که OneUptime خودش سفارش می‌دهد: برای نشانی نصب شما با `PROVISION_SSL=true` (`ssl.provision` در چارت Helm)، و برای دامنه‌های اختصاصی صفحه‌های وضعیت | [گواهی‌های صفحه وضعیت](/docs/status-pages/branding-and-domains#گواهیهای-ssl) |
| به‌روزرسانی امضاهای ClamAV، از `database.clamav.net` | بررسی بدافزار فایل‌هایی که افراد می‌فرستند، وقتی ClamAV همراه OneUptime را روشن کنید | [بررسی بدافزار](/docs/forms/sharing-and-security#بررسی-بدافزار) |

اتصال‌های جهت مخالف - SendGrid که ایمیل ورودی را تحویل می‌دهد، و Slack و Microsoft Teams که فراخوانی برگشتی انجام می‌دهند - نیاز دارند که ingress از اینترنت در دسترس باشد. اینکه برنامه و پراب‌ها به کدام نشانی‌های خصوصی برسند با شماست: [دسترسی به شبکه خصوصی](/docs/self-hosted/private-network-access) را ببینید.

لوگوی OneUptime درون هر ایمیلی که OneUptime می‌فرستد جای دارد، پس حتی در شبکه‌ای بدون دسترسی به اینترنت هم نشان داده می‌شود، و باز کردن یک ایمیل چیزی از میزبان دیگری نمی‌خواهد. لوگویی که خودتان بارگذاری می‌کنید هم درون ایمیل جای می‌گیرد: لوگوی خودتان اگر یک PNG، JPEG یا GIF باشد، و لوگوی یک صفحه وضعیت اگر یک PNG، JPEG، GIF، WebP یا SVG باشد، که OneUptime آن را به تصویری به اندازهٔ سربرگ ایمیل تبدیل می‌کند. هر تصویر دیگری که بارگذاری می‌کنید از نشانی OneUptime شما نشان داده می‌شود، پس کسانی که این ایمیل‌ها را می‌خوانند باید بتوانند به آن برسند، و لوگوی SVG یک صفحه وضعیت که واژه‌هایش متن هستند و نه شکل نیز همین‌طور نشان داده می‌شود.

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

## گام‌های بعدی

:::cards
- [Docker Compose](/docs/installation/docker-compose): همهٔ اجزا را روی یک ماشین نصب کنید.
- [اندازه‌گذاری و برنامه‌ریزی ظرفیت](/docs/installation/sizing): هر لایه چقدر CPU، حافظه و دیسک نیاز دارد.
- [پراب‌های سفارشی](/docs/probe/custom-probe): یک پراب را درون شبکه‌ای دیگر اجرا کنید.
- [نسخه سازمانی](/docs/self-hosted/enterprise): ایمیج‌های Enterprise چه چیزی اضافه می‌کنند و پروانه‌دهی چطور کار می‌کند.
:::
## Next steps

:::cards
- [Docker Compose](/docs/installation/docker-compose): Install every component on one machine.
- [Sizing & Capacity Planning](/docs/installation/sizing): How much CPU, memory and disk each tier needs.
- [Custom Probes](/docs/probe/custom-probe): Run a probe inside another network.
- [Enterprise Edition](/docs/self-hosted/enterprise): What the Enterprise images add, and how licensing works.
:::

