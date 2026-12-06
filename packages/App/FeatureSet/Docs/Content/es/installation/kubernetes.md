# Kubernetes y Helm

Ejecuta OneUptime en tu propio clúster de Kubernetes con el chart de Helm. Tu servidor de OneUptime sirve esta página él mismo, así que se abre sin acceso a internet y describe el chart de la versión que ejecutas. Cada valor que acepta el chart está en la documentación del propio chart, en [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Instalar el chart](#instalar-el-chart): Un archivo de valores y dos comandos.
- [Hacer copias de seguridad de tus datos](#hacer-copias-de-seguridad-de-tus-datos): PostgreSQL y ClickHouse, en un almacenamiento fuera del clúster.
- [Guardar tus claves](#guardar-tus-claves): Aquello sin lo que tus copias de seguridad no se pueden leer.
- [Vigilar OneUptime desde fuera](#vigilar-oneuptime-desde-fuera): Entérate de cuándo se detiene, desde otro lugar.
- [Troubleshooting](#troubleshooting): diagnose.sh, the pods' logs, OneUptime Health, and what to check first.
:::

## Instalar el chart

Crea un `values.yaml` con el nombre de dominio o la dirección IP que se usará, sin `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` sizes every pod and volume. `small` runs one pod of each service, for one team or a trial. `medium` runs two of each, with autoscaling, for production. With `scale: auto`, the chart chooses between the two from your cluster's nodes. [Sizing](/docs/installation/sizing) says how much telemetry each keeps. Without `scale`, each service runs one pod with little CPU and memory, and the install notes say what that leaves out.

Después instala el chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Ha funcionado cuando** `kubectl get pods` muestra todos los pods `Running` y la dirección abre OneUptime. La [Guía de autoalojamiento](/docs/installation/self-hosting-guide) sigue desde ahí: HTTPS, la cuenta de administración y el correo, los SMS y las llamadas.

Para comprobarlo desde dentro del clúster, ejecuta `helm test my-oneuptime --logs`. Pregunta a OneUptime qué le pasa, como una base de datos a la que no llega o una migración que falló, e imprime cada problema con su solución. Los pasos de configuración que un servidor nuevo aún tiene pendientes, como el correo y HTTPS, aparecen en la lista y no hacen que falle.

### Crear la cuenta de administración

La primera cuenta de un servidor nuevo se convierte en su administrador principal, y solo el enlace de registro que lleva el token de configuración del servidor puede crearla. El chart guarda el token en el Secret `my-oneuptime-secrets`, y `helm install` imprime el comando que imprime el enlace:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

Para que OneUptime cree la cuenta al arrancar, sin navegador, pon su contraseña en un Secret y nómbralo en `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Cuando el servidor ya tiene una cuenta, no se usa ninguno de los dos, y puedes borrar ese Secret. Para que el registro esté desactivado desde el primer arranque, de modo que solo las personas invitadas a un proyecto puedan crear una cuenta, define también `disableSignup: true`. OneUptime lo lee una sola vez, mientras el servidor es nuevo: a partir de ahí decide **Permitir el registro** en **Ajustes > Autenticación** del Admin Dashboard.

### Check your installation

When something does not work, run `diagnose.sh` on a computer whose `kubectl` reaches the cluster. It checks a Helm install as the doctor checks Docker Compose: every pod and why one does not start, an upgrade that is stuck, PostgreSQL, ClickHouse and Valkey, what OneUptime says is wrong with itself, the address people open and its certificate, and the ingress. It only reads, and it ends with what it found, worst first, each with its fix. Every OneUptime serves the script of its own release:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

It finds the release and its namespace itself; name them with `--namespace` and `--release` when it cannot. While OneUptime does not answer, download the script from `https://oneuptime.com/install/diagnose`, the latest release's, which checks earlier releases too. It exits with `1` when something needs fixing, and with `2` when it could not run a check.

## Hacer copias de seguridad de tus datos

OneUptime guarda sus datos en los volúmenes persistentes del clúster: PostgreSQL contiene tus proyectos, monitores, incidentes, páginas de estado y usuarios, y ClickHouse tus logs, trazas y métricas. Haz copias de seguridad de ambos en un almacenamiento fuera del clúster, de una de estas formas:

- **Las copias de seguridad programadas de la Enterprise Edition.** Configúralas en el Admin Dashboard, en **Ajustes > Copias de seguridad**. Consulta [Copias de seguridad](/docs/installation/backups).
- **Las copias de seguridad de los volúmenes persistentes de tu proveedor de nube**, como instantáneas programadas de los discos de PostgreSQL y de ClickHouse.
- **Las copias de seguridad por instantánea de volumen de CloudNativePG**, cuando PostgreSQL se ejecuta en el operador CloudNativePG. Actívalas en `values.yaml` y después aplica el cambio:

```yaml title="values.yaml"
postgresOperator:
  cnpg:
    enabled: true
    backup:
      enabled: true
      schedule: "0 0 3 * * *"
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Con esta programación se hace una copia de seguridad de PostgreSQL cada día a las 03:00. CloudNativePG no borra las instantáneas de volumen antiguas, así que borra tú las que ya no necesites. [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

### Avisar a OneUptime de tus copias de seguridad

OneUptime cannot see your snapshots unless they tell it. Have your backup tool run this command each time a backup finishes, with `failed` in place of `succeeded` for one that failed:

```bash
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js succeeded
```

The command runs in the OneUptime app pod, which holds the cluster key, and tells OneUptime that a backup finished just then. Run it wherever `kubectl` reaches your cluster.

The command can also say how big the backup was, with `--size-bytes`, and when it finished, with `--finished-at`, such as `--finished-at 2026-12-04T03:00:00Z`. Without `--finished-at`, OneUptime takes the time the command runs.

El elemento Copias de seguridad de la página **Configuración del servidor** del Admin Dashboard muestra entonces cuándo terminó la última copia. Lo dice cuando la última falló, y muestra tus copias de seguridad como desactualizadas cuando ninguna ha terminado en 7 días.

Con las copias de seguridad de CloudNativePG activadas, el chart avisa a OneUptime por ti: cada hora, un pequeño CronJob informa de cómo fue la más reciente. Para desactivarlo, define `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false`.

Con Velero, añade a tu Schedule un hook posterior a la copia. Velero lo ejecuta en el pod de la app de OneUptime, que tiene la clave del clúster, después de copiar ese pod. Le dice a OneUptime que se hizo una copia, pero no si funcionó cada parte de ella:

```yaml title="velero-schedule.yaml"
apiVersion: velero.io/v1
kind: Schedule
metadata:
  name: oneuptime
  namespace: velero
spec:
  schedule: "0 3 * * *"
  template:
    includedNamespaces:
      - default # OneUptime's namespace
    hooks:
      resources:
        - name: tell-oneuptime
          labelSelector:
            matchLabels:
              app: my-oneuptime-app
          post:
            - exec:
                container: my-oneuptime-app
                command:
                  - node
                  - /usr/src/app/scripts/backup-check-in.js
                  - succeeded
                onError: Continue
```

With any other tool, end the script that runs your backups with the command, so that a failed backup says so too:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- node scripts/backup-check-in.js "$outcome"
```

If your backups cannot run the command, click **This server is backed up** on the Backups item instead, and OneUptime takes your word for it.

## Guardar tus claves

Lo que OneUptime cifra solo se puede leer con el `encryptionSecret` con el que se cifró. Define tú mismo `oneuptimeSecret` y `encryptionSecret` en `values.yaml`, para que ninguna actualización los sustituya, y guarda una copia con tus copias de seguridad, fuera del clúster:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Vigilar OneUptime desde fuera

OneUptime avisa a sus administradores principales cuando fallan su correo, sus sondas o sus bases de datos, pero los avisa desde dentro. Cuando se detienen el clúster, PostgreSQL, Valkey o los pods de los workers, nada dentro de él puede avisar a nadie. Así que vigílalo también desde otro lugar: desde OneUptime Cloud, desde un segundo OneUptime o desde cualquier servicio de disponibilidad.

Envía un heartbeat: una solicitud que OneUptime envía cada minuto mientras está bien, es decir, mientras PostgreSQL, ClickHouse y Valkey responden y un servidor toma sus tareas en segundo plano. En OneUptime Cloud o en otro OneUptime, [crea un monitor de solicitudes entrantes](/docs/monitor/incoming-request-monitor#crear-un-monitor-de-solicitudes-entrantes) que se ponga sin conexión cuando no llegue ninguna solicitud, como en [Alertar cuando dejan de llegar pings](/docs/monitor/incoming-request-monitor#marcar-sin-conexión-si-no-hay-latido-en-10-minutos-un-interruptor-de-hombre-muerto). Pon su URL de heartbeat en `values.yaml` y aplica el cambio:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Cada solicitud es un POST con la versión de OneUptime, y nada más. La parte superior de **Estado de OneUptime** en el Admin Dashboard muestra cuándo se envió la última y qué respondió la URL.

Apunta también un monitor HTTP a `https://<host>/status/health`. Responde `200` mientras nada en **Estado de OneUptime** necesite arreglo, y `503` mientras algo lo necesite, o mientras OneUptime no pueda saberlo. No necesita iniciar sesión, así que no dice más que `ok`, `degraded` o `unknown`. `/status/database`, `/status/global-cache` y `/status/analytics-database` responden `200` mientras PostgreSQL, Valkey y ClickHouse respondan.

## Troubleshooting

Start with [`diagnose.sh`](#check-your-installation), on a computer whose `kubectl` reaches the cluster. It checks the pods, the databases, the volumes, the ingress and the address people open, then prints what OneUptime says is wrong with itself, each with its fix and a link to its guide:

```bash
bash diagnose.sh
```

The Admin Dashboard lists the same findings at the top of **OneUptime Health**, and [OneUptime Health](/docs/self-hosted/oneuptime-health) explains each one, with the commands that confirm and fix it. `helm test my-oneuptime --logs` asks OneUptime for them from inside the cluster, with nothing to download.

To see the errors each of OneUptime's pods logged in the last hour too, each line with its pod and its time, add `--logs`. `--since` reads further back, and `--component` reads one component's pods, such as nginx's:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

It reads every replica and every container, init containers too, and for a container that restarted, the run before the restart, whose log says why it stopped. Each component shows its last 10 errors and how many there were. Without the script, `kubectl` reads the same logs, as every pod of OneUptime carries the label `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

With a label, `kubectl logs` reads only the last 10 lines of each log unless `--tail=-1` says otherwise, and stops at the first pod still starting unless `--ignore-errors` says otherwise.

### What the chart warns about

`helm install` and `helm upgrade` end with the chart's warnings about your values: incoming email that is refused, settings that no longer reach the cache, a second way in around your ingress controller, autoscaling that cannot work, and more. They scroll away in a CI log, and Argo CD and Flux never show them. The chart also renders them into the ConfigMap `<release>-chart-findings`, which the app pods mount: **OneUptime Health** lists each warning with its fix, and `diagnose.sh` prints them before anything else.

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

Change the value each warning names in your Helm values and run `helm upgrade`, or sync the application in Argo CD: a warning is gone once the chart renders without it. When **OneUptime Health** says it could not read them, run `helm upgrade` or sync again, so the chart writes the ConfigMap again.

### Pods are not ready

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** no node has the CPU or memory the pod asks for, or its volume claim is not bound. `kubectl describe pod` says which.
- **Running, but not ready:** as it starts, each pod of the app, the workers, the telemetry writer and ingest waits until PostgreSQL, Valkey and ClickHouse answer, so Kubernetes does not restart it. Its log says which one it waits for and why, such as a password the database refuses. Fix what the line names in your Helm values, then run `helm upgrade`. After an upgrade, the new pods also wait for the release's migrations: see [The migrate Job failed](#the-migrate-job-failed).
- **CrashLoopBackOff:** the log of the run before the last restart says why it stopped, and `diagnose.sh` names the container, how its last run ended and the first error line of that run's log. `OOMKilled` in `kubectl describe pod` means it needs more memory: raise `resources.limits.memory` in its section of your Helm values, then run `helm upgrade`.
- **ImagePullBackOff:** the cluster cannot pull the image. Check that its nodes reach the registry.

What the app's pods wait for, in their log:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### The migrate Job failed

With the chart's default `migrate.hook: false`, `helm upgrade` returns at once: the migrate Job applies the new release's database migrations in the background, and the new pods wait for them, not ready, while the old pods keep serving. With `migrate.hook: true`, `helm upgrade` waits for the Job, and fails when it fails. `diagnose.sh` says when the Job failed, with the end of its log, or has run for more than 15 minutes. Read its log:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

Fix what the log names, then run the migrations again, as [Run the migrations again](/docs/installation/upgrading#run-the-migrations-again) shows.

### The address does not open, or its certificate is not trusted

`diagnose.sh` asks the address people open, from inside the cluster and from your computer, and says what it found. Then look at what stands in front of OneUptime:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

With your own ingress controller (`ingress.enabled`), check that the Ingress has an address and that its host is your `host`. With cert-manager, `kubectl describe certificate` says why a certificate was not issued or renewed. [Turn on HTTPS](/docs/installation/self-hosting-guide#turn-on-https) covers each way.

### A volume is full

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

Raise the volume's size in your Helm values, `postgresql.primary.persistence.size` or `clickhouse.persistence.size`, then run `helm upgrade`: the chart grows the claim in place when its storage class allows it. Automatic pruning, on the **ClickHouse** page of OneUptime Health, keeps ClickHouse's disk from filling.

### Background jobs do not run

The `app` pods run the background jobs, unless `worker.enabled` moves them to `my-oneuptime-worker` pods. While no pod takes a queue's jobs, paging and notifications wait:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[When no server works the queues](/docs/self-hosted/architecture#when-no-server-works-the-queues) says how to have them taken again.

### Live updates do not reach the browser

Pages update on their own through a WebSocket to `/realtime/socket`, or by long-polling where a WebSocket cannot open. The chart's gateway passes both on, and keeps each page's long-polling requests on one app pod. Behind your own ingress controller, check that:

- the Ingress points at the gateway, as it does unless you set `ingress.serviceName`;
- the controller passes the `Upgrade` and `Connection` headers on: ingress-nginx and Traefik do by default;
- the controller keeps a connection open for longer than a minute. With `ingress.className: nginx` the chart sets 300-second timeouts. For another controller, set its read and send timeouts above 60 seconds in `ingress.annotations`, then run `helm upgrade`.

The top of **OneUptime Health** tests live updates from your browser, and says what stopped them.

## Próximos pasos

:::cards
- [Guía de autoalojamiento](/docs/installation/self-hosting-guide): De un clúster vacío a un servidor que te avisa.
- [Actualización](/docs/installation/upgrading): Haz una copia de seguridad antes de cada actualización.
- [Copias de seguridad](/docs/installation/backups): Las copias de seguridad programadas de la Enterprise Edition.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
