# Arquitectura

Una instalación autoalojada de OneUptime es un puñado de contenedores: un ingress por el que entra cada petición, una imagen de aplicación que hace el trabajo, sondas que ejecutan las comprobaciones de tus monitores y tres almacenes de datos. Esta página muestra cómo encajan, qué hace cada uno y qué conexiones atraviesan tu red.

```mermaid title="Una instalación autoalojada de OneUptime"
flowchart TB
    People["Personas y<br/>navegadores"]
    Senders["Emisores de<br/>telemetría:<br/>OpenTelemetry,<br/>Fluent Bit,<br/>syslog, agentes"]
    Targets["Lo que<br/>monitorizas:<br/>interno y público"]
    subgraph Install["Tu red"]
        direction TB
        Ingress["Ingress<br/>(Nginx, TLS)"]
        App["Aplicación<br/>paneles, páginas<br/>de estado,<br/>API, ingesta,<br/>trabajos en<br/>segundo plano"]
        Runner["Runner global"]
        Probe["Sondas"]
        subgraph Data["Almacenes de datos"]
            direction LR
            Postgres[("PostgreSQL<br/>configuración<br/>y estado")]
            ClickHouse[("ClickHouse<br/>logs, métricas,<br/>trazas")]
            Valkey[("Valkey<br/>caché y<br/>colas")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"reclamar<br/>trabajos,<br/>enviar<br/>resultados"| App
    Probe -->|"recoger<br/>trabajo,<br/>enviar<br/>resultados"| App
    Probe -->|"HTTP, TCP, ping,<br/>DNS, SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## Qué muestra

- Las personas llegan a OneUptime a través del **ingress**, que termina TLS y dirige cada petición a la aplicación: el Dashboard, las páginas de estado, la API y cada endpoint de ingesta al que se envía telemetría.
- La **aplicación** lee y escribe su estado en PostgreSQL, guarda la telemetría en ClickHouse y usa Valkey (el fork con licencia BSD de Redis 7.2) como caché y para las colas que procesan sus trabajos en segundo plano.
- Las **sondas** pueden ejecutarse dentro de tu clúster (recomendado) y/o en otro punto de tu red. Pueden monitorizar:
  - Servicios internos/privados detrás de tu cortafuegos.
  - Recursos externos/públicos en internet.
- Los resultados de las sondas se envían a la aplicación, se encolan en Valkey y los trabajos en segundo plano los procesan hacia tus almacenes de datos. Una sonda situada en otro punto de tu red llega a la aplicación a través del ingress, en tu URL de OneUptime.
- La telemetría (métricas, trazas, logs y más) la ingiere la misma aplicación y se guarda en ClickHouse.

> [!NOTE]
> Si usas PostgreSQL, Valkey (o Redis) o ClickHouse externos en lugar de los incluidos, la aplicación se conecta a tus endpoints externos. El flujo lógico sigue siendo el mismo.

## Los componentes

| Componente | Servicio de Docker Compose | Chart de Helm | Qué hace |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | Termina TLS, sirve tu nombre de host y los dominios de tus páginas de estado, y dirige cada petición a la aplicación. |
| Aplicación | `app` | `app` | El Dashboard, las páginas de estado, los endpoints de API e ingesta y, salvo que los separes, los trabajos en segundo plano. |
| Worker | Parte de `app` | `worker` (desactivado por defecto) | Los trabajos en segundo plano, en sus propios pods, para que el procesamiento intenso de colas nunca compita con las peticiones a la API. |
| Critical worker | Part of `app` | `criticalWorker` (on from the medium scale profile up) | On-call paging and escalations, the probes' results, the telemetry monitors' evaluations and new incidents' follow-ups, in pods of their own, so a flood of telemetry cannot slow them. |
| Telemetry writer | Parte de `app` | `telemetryWriter` (desactivado por defecto) | Un nivel de tamaño fijo que hace cada inserción en ClickHouse, para que las inserciones se mantengan acotadas por mucho que escalen los workers. |
| Sonda | `probe-1` | `probes` | Ejecuta las comprobaciones de los monitores y devuelve los resultados. Cada sonda incluida es una sonda global que pueden usar todos los proyectos. |
| Runner global | `global-runner` | `globalRunner` | Un [Runner global](/docs/runbooks/agents#runners-globales): ejecuta los pasos JavaScript de todos los proyectos que no eligen un Runner propio, cada uno en un sandbox que solo llega a internet, y las correcciones de código de OneUptime AI en cada repositorio de código que no elige ninguno. Tiene su propia clave y nada más del servidor. Los pasos Bash, SSH y kubectl se ejecutan en [Runners](/docs/runbooks/agents) que instalas donde deban ejecutarse. |
| PostgreSQL | `postgres` | `postgresql`, o `postgresOperator.cnpg` | Proyectos, monitores, incidentes, usuarios y todos los demás ajustes y estados. |
| ClickHouse | `clickhouse` | `clickhouse`, o `clickhouseOperator.altinity` | Logs, métricas, trazas, excepciones, perfiles y logs de monitores. |
| Valkey | `valkey` | `valkey` | La caché, las colas de trabajos y el estado de corta duración, como los acuses de push pendientes. |
| ClamAV | `clamav` | `clamav` (desactivado por defecto) | Analiza en busca de malware los archivos que envían las personas antes de guardarlos. Solo se ejecuta si lo activa: `COMPOSE_PROFILES=clamav` con Docker Compose, `clamav.enabled` con Helm. |

Todos los roles de la aplicación son la misma imagen: Docker Compose los ejecuta en un solo contenedor `app`, y el chart de Helm puede ejecutar el worker y el telemetry writer como despliegues propios. Para dimensionar cada nivel, consulta [Dimensionamiento y planificación de capacidad](/docs/installation/sizing).

## Conexiones que salen de tu red

Se hacen cuatro conexiones a menos que cambies un ajuste:

- Una vez al día, la aplicación pregunta a la API de GitHub (`api.github.com`) si hay una versión más reciente. También lee los avisos de seguridad que ha publicado OneUptime, para que tus administradores maestros sepan cuándo alguno afecta a la versión que ejecutas ([Comprobaciones de actualizaciones y seguridad](/docs/self-hosted/update-checks)). Para desactivarlo, establece `updateCheck.disabled: true` en el chart de Helm, o `DISABLE_UPDATE_CHECK=true` en `config.env` con Docker Compose.
- Una vez al día, la aplicación comunica a `oneuptime.com` la dirección de tu instalación y la versión que ejecuta, para que OneUptime sepa qué instalaciones siguen ejecutando una versión con un problema de seguridad. No se envía nada sobre tus usuarios, proyectos o datos de monitorización. Para desactivarlo, establece `instanceCheckIn.disabled: true` en el chart de Helm, o `DISABLE_INSTANCE_CHECK_IN=true` en `config.env` con Docker Compose.
- Registrarse con «Notificarme sobre parches de seguridad y nuevas versiones» marcado, como está al principio, envía a `oneuptime.com` el nombre y el correo de la persona, la empresa y el teléfono que haya indicado, y la dirección y la versión de tu instalación. Desmárcalo en una red sin acceso a internet. Con la llamada diaria de arriba desactivada, el formulario ya no lo ofrece y no se envía nada.
- En Kubernetes, las sondas recurren a los resolutores públicos `8.8.8.8` y `1.1.1.1` después del DNS de tu propio clúster. Establece `dnsConfig.nameservers` en `[]` para que todas las consultas se queden en tu propio DNS.

Todo lo demás solo se conecta hacia fuera cuando lo activas, y cada conexión tiene una página que indica las direcciones exactas que hay que permitir:

| Conexión saliente | Se usa para | Dónde leer más |
| --- | --- | --- |
| Correo (SMTP, o la API de SendGrid) | Notificaciones e invitaciones | [SMTP](/docs/emails/smtp) |
| Twilio | SMS y llamadas telefónicas | [Integración con Twilio](/docs/self-hosted/twilio-integration) |
| El relé de push de OneUptime, o Expo | Notificaciones push móviles | [Notificaciones push](/docs/self-hosted/push-notifications) |
| Slack y Microsoft Teams | Notificaciones y acciones en el espacio de trabajo | [Integración con Slack](/docs/self-hosted/slack-integration) |
| Un proveedor de LLM, como OpenAI, Anthropic, Microsoft Foundry o un modelo que ejecutas tú mismo | OneUptime AI | [Proveedores de LLM](/docs/ai/llm-provider) |
| `oneuptime.com` | Activar una licencia Enterprise en línea | [Edición Enterprise](/docs/self-hosted/enterprise) |
| Let's Encrypt | Certificados que OneUptime pide por su cuenta: para la dirección de tu instalación con `PROVISION_SSL=true` (`ssl.provision` en el chart de Helm) y para los dominios propios de las páginas de estado | [Certificados de páginas de estado](/docs/status-pages/branding-and-domains#certificados-ssl) |
| Actualizaciones de firmas de ClamAV, desde `database.clamav.net` | Análisis de malware de los archivos que envían las personas, cuando activas el ClamAV incluido con OneUptime | [Análisis de malware](/docs/forms/sharing-and-security#análisis-de-malware) |

Las conexiones en sentido contrario – SendGrid entregando correo entrante, Slack y Microsoft Teams devolviendo llamadas – necesitan que el ingress sea accesible desde internet. Qué direcciones privadas pueden alcanzar la aplicación y las sondas lo decides tú: consulta [Acceso a red privada](/docs/self-hosted/private-network-access).

El logotipo de OneUptime va dentro de cada correo que envía OneUptime, así que se ve incluso en una red sin acceso a internet, y abrir un correo no le pide nada a ningún otro host. Un logotipo que subes tú también va dentro del correo: tu propio logotipo cuando es un PNG, JPEG o GIF, y el logotipo de una página de estado cuando es un PNG, JPEG, GIF, WebP o SVG, que OneUptime convierte en una imagen del tamaño de la cabecera del correo. Cualquier otra imagen que subas se muestra desde tu URL de OneUptime, a la que deben poder acceder quienes lean esos correos, y lo mismo pasa con el logotipo SVG de una página de estado cuyas palabras son texto y no formas.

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

## Próximos pasos

:::cards
- [Docker Compose](/docs/installation/docker-compose): Instala todos los componentes en una sola máquina.
- [Dimensionamiento y planificación de capacidad](/docs/installation/sizing): Cuánta CPU, memoria y disco necesita cada nivel.
- [Sondas personalizadas](/docs/probe/custom-probe): Ejecuta una sonda dentro de otra red.
- [Edición Enterprise](/docs/self-hosted/enterprise): Qué añaden las imágenes Enterprise y cómo funcionan las licencias.
:::
## Next steps

:::cards
- [Docker Compose](/docs/installation/docker-compose): Install every component on one machine.
- [Sizing & Capacity Planning](/docs/installation/sizing): How much CPU, memory and disk each tier needs.
- [Custom Probes](/docs/probe/custom-probe): Run a probe inside another network.
- [Enterprise Edition](/docs/self-hosted/enterprise): What the Enterprise images add, and how licensing works.
:::

