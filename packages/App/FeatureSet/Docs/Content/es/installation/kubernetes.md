# Kubernetes y Helm

Ejecuta OneUptime en tu propio clúster de Kubernetes con el chart de Helm. Tu servidor de OneUptime sirve esta página él mismo, así que se abre sin acceso a internet y describe el chart de la versión que ejecutas. Cada valor que acepta el chart está en la documentación del propio chart, en [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Instalar el chart](#instalar-el-chart): Un archivo de valores y dos comandos.
- [Hacer copias de seguridad de tus datos](#hacer-copias-de-seguridad-de-tus-datos): PostgreSQL y ClickHouse, en un almacenamiento fuera del clúster.
- [Guardar tus claves](#guardar-tus-claves): Aquello sin lo que tus copias de seguridad no se pueden leer.
- [Troubleshooting](#troubleshooting): diagnose.sh, the pods' logs, OneUptime Health, and what to check first.
:::

## Instalar el chart

Crea un `values.yaml` con el nombre de dominio o la dirección IP que se usará, sin `http://`:

```yaml title="values.yaml"
host: oneuptime.example.com
```

Después instala el chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Ha funcionado cuando** `kubectl get pods` muestra todos los pods `Running` y la dirección abre OneUptime. La [Guía de autoalojamiento](/docs/installation/self-hosting-guide) sigue desde ahí: HTTPS, la cuenta de administración y el correo, los SMS y las llamadas.

To check it from inside the cluster, run `helm test my-oneuptime --logs`. It asks OneUptime what is wrong with itself, such as a database it cannot reach or a migration that failed, and prints each problem with its fix. The setup steps a new server still has open, such as email and HTTPS, are listed and do not fail it.

### Create the admin account

The first account on a new server becomes its master admin, and only the sign-up link that holds the server's setup token can create it. The chart keeps the token in the `my-oneuptime-secrets` Secret, and `helm install` prints the command that prints the link:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

To have OneUptime create the account as it starts, with no browser, put its password in a Secret and name it in `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Once the server has an account, neither is used, and you can delete that Secret. To have sign-up off from the first start, so that only people invited to a project can create an account, also set `disableSignup: true`. OneUptime reads it once, while the server is new: from then on, **Let people sign up** under **Settings > Authentication** in the Admin Dashboard decides.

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

Con esta programación se hace una copia de seguridad de PostgreSQL cada día a las 03:00. CloudNativePG no borra las instantáneas de volumen antiguas, así que borra tú las que ya no necesites.

OneUptime no ve las copias de seguridad que se hacen fuera de él. Cuando las tuyas estén en marcha, haz clic en **Este servidor tiene copias de seguridad** en el elemento Copias de seguridad de la página **Configuración del servidor** del Admin Dashboard. [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way can lose, and how to rehearse a restore.

## Guardar tus claves

Lo que OneUptime cifra solo se puede leer con el `encryptionSecret` con el que se cifró. Define tú mismo `oneuptimeSecret` y `encryptionSecret` en `values.yaml`, para que ninguna actualización los sustituya, y guarda una copia con tus copias de seguridad, fuera del clúster:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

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
