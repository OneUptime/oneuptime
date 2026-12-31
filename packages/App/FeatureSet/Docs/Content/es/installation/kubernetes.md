# Kubernetes y Helm

Ejecuta OneUptime en tu propio clúster de Kubernetes con el chart de Helm. Tu servidor de OneUptime sirve esta página él mismo, así que se abre sin acceso a internet y describe el chart de la versión que ejecutas. Cada valor que acepta el chart está en la documentación del propio chart, en [Artifact Hub](https://artifacthub.io/packages/helm/oneuptime/oneuptime).

:::cards
- [Instalar el chart](#instalar-el-chart): Un archivo de valores y dos comandos.
- [Hacer copias de seguridad de tus datos](#hacer-copias-de-seguridad-de-tus-datos): PostgreSQL y ClickHouse, en un almacenamiento fuera del clúster.
- [Guardar tus claves](#guardar-tus-claves): Aquello sin lo que tus copias de seguridad no se pueden leer.
- [Vigilar OneUptime desde fuera](#vigilar-oneuptime-desde-fuera): Entérate de cuándo se detiene, desde otro sitio.
- [Solución de problemas](#solución-de-problemas): diagnose.sh, los registros de los pods, Estado de OneUptime y qué comprobar primero.
:::

## Instalar el chart

Crea un `values.yaml` con el nombre de dominio o la dirección IP que se usará, sin `http://`, y el tamaño con el que ejecutarlo:

```yaml title="values.yaml"
host: oneuptime.example.com
# One team: small.
# Production: medium.
scale: small
```

`scale` dimensiona cada pod y cada volumen. `small` ejecuta un pod de cada servicio, para un equipo o una prueba. `medium` ejecuta dos de cada uno, con escalado automático, para producción. Con `scale: auto`, el chart elige entre los dos a partir de los nodos de tu clúster. [Dimensionamiento](/docs/installation/sizing) indica cuánta telemetría conserva cada uno. Sin `scale`, cada servicio ejecuta un pod con poca CPU y memoria, y las notas de instalación dicen lo que eso deja fuera. O deja que un script lea tu clúster y escriba `values.yaml` por ti: consulta [O deja que configure.sh lo escriba](#o-deja-que-configuresh-lo-escriba).

Después instala el chart:

```bash
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install my-oneuptime oneuptime/oneuptime -f values.yaml
```

**Ha funcionado cuando** `kubectl get pods` muestra todos los pods `Running` y la dirección abre OneUptime. La [Guía de autoalojamiento](/docs/installation/self-hosting-guide) sigue desde ahí: HTTPS, la cuenta de administración y el correo, los SMS y las llamadas.

Para comprobarlo desde dentro del clúster, ejecuta `helm test my-oneuptime --logs`. Pregunta a OneUptime qué le pasa, como una base de datos a la que no llega o una migración que falló, y muestra cada problema con su solución. Los pasos de configuración que un servidor nuevo aún tiene pendientes, como el correo y HTTPS, se listan y no hacen que falle.

### O deja que configure.sh lo escriba

`configure.sh` lee tu clúster, hace las mismas preguntas que el instalador de Docker Compose y escribe un `values.yaml` comentado para el chart:

```bash
curl -fsSLO https://helm-chart.oneuptime.com/configure.sh
bash configure.sh
```

Pregunta por la dirección que abrirán los usuarios; cómo llegan a OneUptime (el balanceador de carga propio del chart, tu controlador de ingress, tu Gateway o un puerto en cada nodo); dónde termina HTTPS (en el gateway del chart con un certificado de Let's Encrypt, en tu controlador de ingress, Gateway o proxy, o en ningún sitio); el tamaño; bases de datos propias, si las hay; y si una herramienta de GitOps instala el chart. Cada pregunta propone la respuesta que encaja con el clúster leído.

Lee el clúster del contexto actual de `kubectl` con `kubectl get` y no cambia nada en él:

- los nodos, para ver en qué nube se ejecutan y qué elegiría `scale: auto` a partir de ellos;
- si un Service de tipo `LoadBalancer` obtiene una dirección allí: los balanceadores de carga de una nube, MetalLB o Cilium;
- las clases de ingress, los Gateways y los ClusterIssuers de cert-manager;
- las StorageClasses: cuando ninguna es la predeterminada, lo indica y ofrece las que existen;
- el nivel de Pod Security del espacio de nombres y si el clúster es OpenShift o GKE Autopilot;
- si KEDA o CloudNativePG ya se ejecutan allí;
- a qué resuelve la dirección.

Los valores que escribe indican con una palabra cada uno, `exposure` y `tls`, cómo llegan los usuarios a OneUptime y dónde termina TLS, con un comentario en cada ajuste. Los comprueba contra el chart con `helm template` y después imprime el comando `helm upgrade --install` que instala OneUptime con ellos. No pide ninguna contraseña ni escribe ninguna en un archivo. Las bases de datos propias y una herramienta de GitOps que renderice el chart con `helm template` necesitan Secrets, y para ellas escribe `oneuptime-secrets.sh`, los comandos `kubectl create secret` que se ejecutan una vez antes de la primera instalación.

Para ejecutarlo sin preguntas, por ejemplo en CI, define `ONEUPTIME_HOST` y cualquier otra respuesta como variable; `bash configure.sh --help` las enumera:

```bash
ONEUPTIME_HOST=oneuptime.example.com ONEUPTIME_EXPOSURE=ingress \
  ONEUPTIME_TLS=external ONEUPTIME_SCALE=medium bash configure.sh
```

Necesita `kubectl` y `helm`, y bash 3.2 o posterior, el `/bin/bash` de macOS. Sin un clúster al que pueda llegar, escribe los valores únicamente a partir de tus respuestas.

### Crear la cuenta de administrador

La primera cuenta de un servidor nuevo se convierte en su administrador maestro, y solo el enlace de registro que contiene el token de configuración del servidor puede crearla. El chart guarda el token en el Secret `my-oneuptime-secrets`, y `helm install` muestra el comando que muestra el enlace:

```bash
echo "http://oneuptime.example.com/accounts/register?setup=$(kubectl get secret my-oneuptime-secrets -o jsonpath='{.data.setup-token}' | base64 -d)"
```

Para que OneUptime cree la cuenta al arrancar, sin navegador, guarda su contraseña en un Secret y nómbralo en `values.yaml`:

```bash
kubectl create secret generic oneuptime-first-admin --from-literal=password='<15 to 100 characters>'
```

```yaml title="values.yaml"
firstAdmin:
  email: you@example.com
  existingSecret:
    name: oneuptime-first-admin
```

Cuando el servidor ya tiene una cuenta, no se usa ninguno de los dos, y puedes borrar ese Secret. Para que el registro esté desactivado desde el primer arranque, de modo que solo las personas invitadas a un proyecto puedan crear una cuenta, define también `disableSignup: true`. OneUptime lo lee una sola vez, mientras el servidor es nuevo: a partir de entonces decide **Permitir el registro**, en **Ajustes > Autenticación** del Admin Dashboard.

### Comprobar tu instalación

Cuando algo no funcione, ejecuta `diagnose.sh` en un ordenador cuyo `kubectl` llegue al clúster. Comprueba una instalación de Helm como el doctor comprueba Docker Compose: cada pod y por qué uno no arranca, una actualización atascada, PostgreSQL, ClickHouse y Valkey, lo que OneUptime dice que le pasa, la dirección que abren las personas y su certificado, y el ingress. Solo lee, y termina con lo que encontró, lo más grave primero, cada cosa con su solución. Cada OneUptime sirve el script de su propia versión:

```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Encuentra por sí mismo la release y su espacio de nombres; nómbralos con `--namespace` y `--release` cuando no pueda. Mientras OneUptime no responda, descarga el script desde `https://oneuptime.com/install/diagnose`, el de la última versión, que también comprueba las versiones anteriores. Termina con `1` cuando hay algo que arreglar, y con `2` cuando no pudo ejecutar una comprobación.

### Comprobarlo sin bash

En un ordenador sin bash, Windows incluido, la [CLI de OneUptime](/docs/cli/index) comprueba la release solo con `kubectl`:

```bash
oneuptime doctor --kubernetes
```

Encuentra la release y su espacio de nombres como hace `diagnose.sh`, y acepta `--namespace`, `--release`, `--context`, `--logs` y `--json` igual que él. Comprueba lo que falla primero, con los ids que `diagnose.sh` da a sus hallazgos y los mismos códigos de salida: cada pod y por qué uno no arranca, los nodos, el Job de migración de una actualización, los volúmenes, el escalado automático, lo que el chart encontró en tus valores, lo que OneUptime dice que le pasa y la dirección que abre la gente, desde tu ordenador. `diagnose.sh` además comprueba las bases de datos desde dentro de sus pods, el uso de recursos y el ingress, y escribe el paquete de soporte.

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

La programación de arriba hace una copia de PostgreSQL cada día a las 03:00. CloudNativePG no elimina las instantáneas de volumen antiguas, así que elimina tú mismo las que ya no necesites. [Recuperación ante desastres](/docs/installation/disaster-recovery) dice cuánto puede perder cada forma y cómo ensayar una restauración.

### Informar a OneUptime de tus copias de seguridad

OneUptime no puede ver tus instantáneas salvo que se lo digan. Haz que tu herramienta de copias de seguridad ejecute este comando cada vez que termine una copia, con `failed` en lugar de `succeeded` para una que falló:

```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded
```

El comando se ejecuta en el pod de la aplicación de OneUptime, que tiene la clave del clúster, y le dice a OneUptime que una copia acaba de terminar. Ejecútalo desde cualquier lugar donde `kubectl` llegue a tu clúster.

El comando también puede decir el tamaño de la copia, con `--size-bytes`, y cuándo terminó, con `--finished-at`, como `--finished-at 2026-12-04T03:00:00Z`. Sin `--finished-at`, OneUptime toma la hora a la que se ejecuta el comando.

El elemento Copias de seguridad de la página **Configuración del servidor** del Admin Dashboard muestra entonces cuándo terminó la última copia. Lo indica cuando la última falló, y muestra tus copias como desactualizadas cuando ninguna ha terminado en 7 días.

Con las copias de seguridad de CloudNativePG activadas, el chart informa de ellas a OneUptime por ti: cada hora, un pequeño CronJob informa de cómo fue la más reciente. Para desactivarlo, define `postgresOperator.cnpg.backup.reportToOneUptime.enabled: false`.

Con Velero, añade un hook posterior a la copia a tu Schedule. Velero lo ejecuta en el pod de la aplicación de OneUptime, que tiene la clave del clúster, después de hacer la copia de ese pod. Le dice a OneUptime que se hizo una copia, aunque no si funcionaron todas sus partes:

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
                  - /usr/local/bin/oneuptime
                  - backup-check-in
                  - succeeded
                onError: Continue
```

Con cualquier otra herramienta, termina con el comando el script que ejecuta tus copias de seguridad, para que una copia fallida también lo diga:

```bash
if <your backup command>; then outcome=succeeded; else outcome=failed; fi
kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in "$outcome"
```

Si tus copias de seguridad no pueden ejecutar el comando, haz clic en **Este servidor tiene copias de seguridad** en el elemento Copias de seguridad, y OneUptime te toma la palabra.

## Guardar tus claves

Lo que OneUptime cifra solo se puede leer con el `encryptionSecret` con el que se cifró. Define tú mismo `oneuptimeSecret` y `encryptionSecret` en `values.yaml`, para que ninguna actualización los sustituya, y guarda una copia con tus copias de seguridad, fuera del clúster:

```yaml title="values.yaml"
oneuptimeSecret: <random string>
encryptionSecret: <random string>
```

## Vigilar OneUptime desde fuera

OneUptime avisa a sus administradores maestros cuando fallan su correo, sus sondas o sus bases de datos, pero los avisa desde dentro. Cuando el clúster, PostgreSQL, Valkey o los pods worker se detienen, nada dentro de él puede avisar a nadie. Así que vigílalo también desde otro sitio: desde OneUptime Cloud, desde un segundo OneUptime o desde cualquier servicio de monitorización de disponibilidad.

Envía un latido: una solicitud que OneUptime envía cada minuto mientras está bien, es decir, mientras PostgreSQL, ClickHouse y Valkey responden y un servidor toma sus trabajos en segundo plano. En OneUptime Cloud o en otro OneUptime, [crea un monitor de solicitudes entrantes](/docs/monitor/incoming-request-monitor#crear-un-monitor-de-solicitudes-entrantes) que pase a sin conexión cuando no llegue ninguna solicitud, como en [Alertar cuando cesan las llamadas](/docs/monitor/incoming-request-monitor#marcar-sin-conexión-si-no-hay-latido-en-10-minutos-un-interruptor-de-hombre-muerto). Pon su URL de latido en `values.yaml` y después aplica el cambio:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
```

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Cada solicitud es un POST con la versión de OneUptime, y nada más. La parte superior de **Estado de OneUptime**, en el Admin Dashboard, muestra cuándo se envió la última y qué respondió la URL.

Si el proyecto del monitor [exige un secreto en cada solicitud](/docs/monitor/incoming-request-monitor#exigir-un-secreto-en-cada-solicitud), o si otro servicio pide un token bearer, define también ese secreto. Cada solicitud lo lleva entonces, como `Authorization: Bearer`, y no se envía a ninguna otra dirección:

```yaml title="values.yaml"
selfMonitoring:
  heartbeatUrl: https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
  heartbeatSecret: YOUR_SECRET
```

Sin secreto, o con uno incorrecto, un proyecto así responde `401`, y **Estado de OneUptime** lo indica.

La URL contiene la clave del monitor, así que el chart la guarda en un Secret, igual que el secreto, y los pods de OneUptime leen ambos ahí. Para usar en su lugar un Secret tuyo, pon en él la URL bajo la clave `heartbeatUrl` y el secreto, si lo hay, bajo `heartbeatSecret`. Luego indica solo ese Secret:

```yaml title="values.yaml"
selfMonitoring:
  existingSecret:
    name: oneuptime-heartbeat
```

Apunta también un monitor HTTP a `https://<host>/status/health`. Responde `200` mientras nada en **Estado de OneUptime** necesita arreglo, y `503` mientras algo lo necesita, o mientras OneUptime no puede saberlo. No necesita iniciar sesión, así que no dice más que `ok`, `degraded` o `unknown`. `/status/database`, `/status/global-cache` y `/status/analytics-database` responden `200` mientras PostgreSQL, Valkey y ClickHouse responden.

## Solución de problemas

Empieza con [`diagnose.sh`](#comprobar-tu-instalación), en un ordenador cuyo `kubectl` llegue al clúster. Comprueba los pods, las bases de datos, los volúmenes, el ingress y la dirección que abren las personas, y después muestra lo que OneUptime dice que le pasa, cada cosa con su solución y un enlace a su guía:

```bash
bash diagnose.sh
```

El Admin Dashboard lista los mismos hallazgos en la parte superior de **Estado de OneUptime**, y [Estado de OneUptime](/docs/self-hosted/oneuptime-health) explica cada uno, con los comandos que lo confirman y lo arreglan. `helm test my-oneuptime --logs` se los pide a OneUptime desde dentro del clúster, sin descargar nada.

Para ver también los errores que registró cada pod de OneUptime en la última hora, cada línea con su pod y su hora, añade `--logs`. `--since` lee más atrás, y `--component` lee los pods de un componente, como los de nginx:

```bash
bash diagnose.sh --logs
bash diagnose.sh --logs --since 6h --component nginx
```

Lee cada réplica y cada contenedor, también los contenedores de inicio, y, para un contenedor que se reinició, la ejecución anterior al reinicio, cuyo registro dice por qué se detuvo. Cada componente muestra sus 10 últimos errores y cuántos hubo. Sin el script, `kubectl` lee los mismos registros, ya que cada pod de OneUptime lleva la etiqueta `appname=oneuptime`:

```bash
kubectl logs -l appname=oneuptime --all-containers --prefix --timestamps --since=1h --tail=-1 --ignore-errors | grep -iwE 'error|fatal|exception|panic|failed|unhandled'
```

Con una etiqueta, `kubectl logs` solo lee las 10 últimas líneas de cada registro salvo que `--tail=-1` diga otra cosa, y se detiene en el primer pod que aún está arrancando salvo que `--ignore-errors` diga otra cosa.

### De qué avisa el chart

`helm install` y `helm upgrade` terminan con las advertencias del chart sobre tus valores: correo entrante que se rechaza, ajustes que ya no llegan a la caché, una segunda vía de entrada que rodea tu controlador de ingress, un escalado automático que no puede funcionar, y más. Se pierden de vista en el registro de una CI, y Argo CD y Flux nunca las muestran. El chart también las escribe en el ConfigMap `<release>-chart-findings`, que montan los pods de la aplicación: **Estado de OneUptime** lista cada advertencia con su solución, y `diagnose.sh` las muestra antes que nada.

```bash
kubectl get configmap my-oneuptime-chart-findings -o yaml
```

Cambia en tus valores de Helm el valor que nombra cada advertencia y ejecuta `helm upgrade`, o sincroniza la aplicación en Argo CD: una advertencia desaparece en cuanto el chart se genera sin ella. Cuando **Estado de OneUptime** dice que no pudo leerlas, ejecuta `helm upgrade` o vuelve a sincronizar, para que el chart vuelva a escribir el ConfigMap.

### Los pods no están listos

```bash
kubectl get pods
kubectl describe pod <pod>
kubectl logs <pod> --previous --tail=200
```

- **Pending:** ningún nodo tiene la CPU o la memoria que pide el pod, o su reclamación de volumen no está enlazada. `kubectl describe pod` dice cuál de las dos.
- **Running, pero sin estar listo:** al arrancar, cada pod de la aplicación, de los workers, del telemetry writer y de la ingesta espera hasta que PostgreSQL responde, para que Kubernetes no lo reinicie. Su registro dice por qué espera, como una contraseña que la base de datos rechaza. Arregla en tus valores de Helm lo que nombra la línea y después ejecuta `helm upgrade`. Ningún pod espera a ClickHouse ni a Valkey: cuando uno de ellos no responde, lo dicen el registro del pod y **OneUptime Health**. Después de una actualización, los pods nuevos también esperan a las migraciones de la versión: consulta [El Job de migración falló](#el-job-de-migración-falló).
- **CrashLoopBackOff:** el registro de la ejecución anterior al último reinicio dice por qué se detuvo, y `diagnose.sh` nombra el contenedor, cómo terminó su última ejecución y la primera línea de error del registro de esa ejecución. `OOMKilled` en `kubectl describe pod` significa que necesita más memoria: aumenta `resources.limits.memory` en su sección de tus valores de Helm y después ejecuta `helm upgrade`.
- **ImagePullBackOff:** el clúster no puede descargar la imagen. Comprueba que sus nodos llegan al registro de imágenes.

Lo que esperan los pods de la aplicación, en su registro:

```bash
kubectl logs deployment/my-oneuptime-app | grep "Waiting for"
```

### El Job de migración falló

Con el valor predeterminado del chart, `migrate.hook: false`, `helm upgrade` vuelve enseguida: el Job de migración aplica en segundo plano las migraciones de base de datos de la nueva versión, y los pods nuevos las esperan, sin estar listos, mientras los antiguos siguen sirviendo. Con `migrate.hook: true`, `helm upgrade` espera al Job, y falla cuando este falla. `diagnose.sh` indica cuándo el Job falló, con el final de su registro, o lleva más de 15 minutos en ejecución. Lee su registro:

```bash
kubectl get jobs -l app=my-oneuptime-migrate
kubectl logs -l app=my-oneuptime-migrate --prefix --tail=-1
```

Arregla lo que nombra el registro y después vuelve a ejecutar las migraciones, como muestra [Volver a ejecutar las migraciones](/docs/installation/upgrading#vuelva-a-ejecutar-las-migraciones).

### La dirección no se abre, o su certificado no es de confianza

`diagnose.sh` consulta la dirección que abren las personas, desde dentro del clúster y desde tu ordenador, y dice lo que encontró. Después mira lo que hay delante de OneUptime:

```bash
kubectl get ingress,service
kubectl describe certificate -A
```

Con tu propio controlador de ingress (`ingress.enabled`), comprueba que el Ingress tiene una dirección y que su host es tu `host`. Con cert-manager, `kubectl describe certificate` dice por qué no se emitió o no se renovó un certificado. [Activar HTTPS](/docs/installation/self-hosting-guide#activar-https) cubre cada forma.

### Un volumen está lleno

```bash
kubectl get pvc
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- df -h /var/lib/clickhouse
```

Aumenta el tamaño del volumen en tus valores de Helm, `postgresql.primary.persistence.size` o `clickhouse.persistence.size`, y después ejecuta `helm upgrade`: el chart amplía la reclamación sin moverla cuando su clase de almacenamiento lo permite. La depuración automática, en la página **ClickHouse** de Estado de OneUptime, evita que el disco de ClickHouse se llene.

### Los trabajos en segundo plano no se ejecutan

Los pods `app` ejecutan los trabajos en segundo plano, salvo que `worker.enabled` los pase a pods `my-oneuptime-worker`. Mientras ningún pod toma los trabajos de una cola, los avisos y las notificaciones esperan:

```bash
kubectl get pods -l app=my-oneuptime-worker
kubectl logs deploy/my-oneuptime-worker --tail=200
```

[Cuando ningún servidor procesa las colas](/docs/self-hosted/architecture#cuando-ningún-servidor-procesa-las-colas) indica cómo hacer que vuelvan a tomarse.

### Las actualizaciones en directo no llegan al navegador

Las páginas se actualizan solas a través de un WebSocket a `/realtime/socket`, o mediante long-polling donde no se puede abrir un WebSocket. El gateway del chart deja pasar ambos, y mantiene las solicitudes de long-polling de cada página en un mismo pod de la aplicación. Detrás de tu propio controlador de ingress, comprueba que:

- el Ingress apunta al gateway, como hace salvo que definas `ingress.serviceName`;
- el controlador deja pasar las cabeceras `Upgrade` y `Connection`: ingress-nginx y Traefik lo hacen por defecto;
- el controlador mantiene una conexión abierta durante más de un minuto. Con `ingress.className: nginx`, el chart define tiempos de espera de 300 segundos. Para otro controlador, define sus tiempos de espera de lectura y de envío por encima de 60 segundos en `ingress.annotations` y después ejecuta `helm upgrade`.

La parte superior de **Estado de OneUptime** prueba las actualizaciones en directo desde tu navegador, y dice qué las detuvo.

## Próximos pasos

:::cards
- [Guía de autoalojamiento](/docs/installation/self-hosting-guide): De un clúster vacío a un servidor que te avisa.
- [Actualización](/docs/installation/upgrading): Haz una copia de seguridad antes de cada actualización.
- [Copias de seguridad](/docs/installation/backups): Las copias de seguridad programadas de la Enterprise Edition.
- [Trasladar OneUptime](/docs/installation/move): Desde Docker Compose o desde otro clúster, con tus datos y tus claves.
:::
