# Kubernetes y Helm

Ejecuta OneUptime en tu propio clúster de Kubernetes con el chart de Helm. Tu servidor de OneUptime sirve esta página él mismo, así que se abre sin acceso a internet y describe el chart de la versión que ejecutas. Cada valor que acepta el chart está en la documentación del propio chart, en [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Instalar el chart](#instalar-el-chart): Un archivo de valores y dos comandos.
- [Hacer copias de seguridad de tus datos](#hacer-copias-de-seguridad-de-tus-datos): PostgreSQL y ClickHouse, en un almacenamiento fuera del clúster.
- [Guardar tus claves](#guardar-tus-claves): Aquello sin lo que tus copias de seguridad no se pueden leer.
- [Troubleshooting](#troubleshooting): What diagnose.sh and the pods' logs say when something does not work.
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

Start with [`diagnose.sh`](#check-your-installation): it names most problems, each with its fix. To see the errors each of OneUptime's pods logged in the last hour too, each line with its pod and its time, add `--logs`. `--since` reads further back, and `--component` reads one component's pods, such as nginx's:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

It reads every replica and every container, init containers too, and for a container that restarted, the run before the restart, whose log says why it stopped. Each component shows its last 10 errors and how many there were. Without the script, `kubectl` reads the same logs, as every pod of OneUptime carries the label `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

With a label, `kubectl logs` reads only the last 10 lines of each log unless `--tail=-1` says otherwise, and stops at the first pod still starting unless `--ignore-errors` says otherwise.

:::details A pod is not ready, and its log says what it waits for
As it starts, each pod of the app, the workers, the telemetry writer and ingest waits until PostgreSQL, Valkey and ClickHouse answer, so Kubernetes does not restart it. Its log says which one it waits for and why, such as a password the database refuses:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

Fix what the line names in `values.yaml`, then run `helm upgrade`.
:::

:::details A pod restarts again and again
`kubectl get pods` shows how often each pod restarted. The log of the run before the last restart says why it stopped:

```bash
kubectl logs <pod> --previous
```

`diagnose.sh` names a container in a crash loop, how its last run ended and the first error line of that run's log.
:::

:::details helm upgrade returned, but the new pods are not ready
With the chart's default `migrate.hook: false`, `helm upgrade` returns at once: the migrate Job applies the new release's database migrations in the background, and the new pods wait for them, not ready, while the old pods keep serving. `diagnose.sh` says when the Job failed, with the end of its log, or has run for more than 15 minutes.
:::

## Próximos pasos

:::cards
- [Guía de autoalojamiento](/docs/installation/self-hosting-guide): De un clúster vacío a un servidor que te avisa.
- [Actualización](/docs/installation/upgrading): Haz una copia de seguridad antes de cada actualización.
- [Copias de seguridad](/docs/installation/backups): Las copias de seguridad programadas de la Enterprise Edition.
- [Move OneUptime](/docs/installation/move): From Docker Compose or another cluster, with your data and your keys.
:::
