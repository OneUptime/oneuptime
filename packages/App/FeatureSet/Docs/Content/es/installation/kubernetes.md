# Kubernetes y Helm

Ejecuta OneUptime en tu propio clúster de Kubernetes con el chart de Helm. Tu servidor de OneUptime sirve esta página él mismo, así que se abre sin acceso a internet y describe el chart de la versión que ejecutas. Cada valor que acepta el chart está en la documentación del propio chart, en [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Instalar el chart](#instalar-el-chart): Un archivo de valores y dos comandos.
- [Hacer copias de seguridad de tus datos](#hacer-copias-de-seguridad-de-tus-datos): PostgreSQL y ClickHouse, en un almacenamiento fuera del clúster.
- [Guardar tus claves](#guardar-tus-claves): Aquello sin lo que tus copias de seguridad no se pueden leer.
- [Vigilar OneUptime desde fuera](#vigilar-oneuptime-desde-fuera): Entérate de cuándo se detiene, desde otro lugar.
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

## Próximos pasos

:::cards
- [Guía de autoalojamiento](/docs/installation/self-hosting-guide): De un clúster vacío a un servidor que te avisa.
- [Actualización](/docs/installation/upgrading): Haz una copia de seguridad antes de cada actualización.
- [Copias de seguridad](/docs/installation/backups): Las copias de seguridad programadas de la Enterprise Edition.
:::
