# Arquitectura

Una instalación autoalojada de OneUptime es un puñado de contenedores: un ingress por el que entra cada petición, una imagen de aplicación que hace el trabajo, sondas que ejecutan las comprobaciones de tus monitores y los almacenes de datos. Esta página muestra cómo encajan, qué hace cada uno y qué conexiones atraviesan tu red.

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
            Postgres[("PostgreSQL<br/>configuración,<br/>estado y colas")]
            ClickHouse[("ClickHouse<br/>logs, métricas,<br/>trazas")]
            Valkey[("Valkey<br/>(opcional)<br/>caché, contadores<br/>y bloqueos")]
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
- La **aplicación** guarda su estado y las colas de sus trabajos en segundo plano en PostgreSQL, y la telemetría en ClickHouse. Su caché, sus contadores y sus bloqueos están en Valkey (el fork con licencia BSD de Redis 7.2) donde funciona uno, que también transmite las actualizaciones en vivo. El chart de Helm ejecuta uno. Docker Compose solo lo hace si lo activas, y si no, la aplicación los guarda ella misma.
- Las **sondas** pueden ejecutarse dentro de tu clúster (recomendado) y/o en otro punto de tu red. Pueden monitorizar:
  - Servicios internos/privados detrás de tu cortafuegos.
  - Recursos externos/públicos en internet.
- Los resultados de las sondas se envían a la aplicación, se encolan en PostgreSQL y los trabajos en segundo plano los procesan hacia tus almacenes de datos. Una sonda situada en otro punto de tu red llega a la aplicación a través del ingress, en tu URL de OneUptime.
- La telemetría (métricas, trazas, logs y más) la ingiere la misma aplicación y se guarda en ClickHouse.

> [!NOTE]
> Si usas PostgreSQL, Valkey (o Redis) o ClickHouse externos en lugar de los incluidos, la aplicación se conecta a tus endpoints externos. El flujo lógico sigue siendo el mismo.

## Los componentes

| Componente | Servicio de Docker Compose | Chart de Helm | Qué hace |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | Termina TLS, sirve tu nombre de host y los dominios de tus páginas de estado, y dirige cada petición a la aplicación. |
| Aplicación | `app` | `app` | El Dashboard, las páginas de estado, los endpoints de API e ingesta y, salvo que los separes, los trabajos en segundo plano. |
| Worker | Parte de `app` | `worker` (desactivado por defecto) | Los trabajos en segundo plano, en sus propios pods, para que el procesamiento intenso de colas nunca compita con las peticiones a la API. |
| Critical worker | Parte de `app` | `criticalWorker` (activado a partir del perfil de escala medium) | Los avisos de guardia y sus escalados, los resultados de las sondas, las evaluaciones de los monitores de telemetría y el seguimiento de los incidentes nuevos, en sus propios pods, para que una avalancha de telemetría no pueda ralentizarlos. |
| Telemetry writer | Parte de `app` | `telemetryWriter` (desactivado por defecto) | Un nivel de tamaño fijo que hace cada inserción en ClickHouse, para que las inserciones se mantengan acotadas por mucho que escalen los workers. |
| Sonda | `probe-1` | `probes` | Ejecuta las comprobaciones de los monitores y devuelve los resultados. Cada sonda incluida es una sonda global que pueden usar todos los proyectos. |
| Browser runner | `browser-runner` | `browserRunner` de cada una de `probes` | Los navegadores en los que una sonda ejecuta sus monitores sintéticos, junto a la sonda. Solo esa sonda llega a él. |
| Runner global | `global-runner` | `globalRunner` | Un [Runner global](/docs/runbooks/agents#runners-globales): ejecuta los pasos JavaScript de todos los proyectos que no eligen un Runner propio, cada uno en un sandbox que solo llega a internet, y las correcciones de código de OneUptime AI en cada repositorio de código que no elige ninguno. Tiene su propia clave y nada más del servidor. Los pasos Bash, SSH y kubectl se ejecutan en [Runners](/docs/runbooks/agents) que instalas donde deban ejecutarse. |
| PostgreSQL | `postgres` | `postgresql`, o `postgresOperator.cnpg` | Proyectos, monitores, incidentes, usuarios y todos los demás ajustes y estados. Las colas de los trabajos en segundo plano. |
| ClickHouse | `clickhouse` | `clickhouse`, o `clickhouseOperator.altinity` | Logs, métricas, trazas, excepciones, perfiles y logs de monitores. |
| Valkey | `valkey` | `valkey`, desactivado de forma predeterminada | La caché, los contadores, los bloqueos y el estado de corta duración, como los acuses de push pendientes, donde funciona uno. Más de una réplica de la aplicación lo necesita. |
| ClamAV | `clamav` | `clamav` (desactivado por defecto) | Analiza en busca de malware los archivos que envían las personas antes de guardarlos. Solo se ejecuta si lo activa: `COMPOSE_PROFILES=clamav` con Docker Compose, `clamav.enabled` con Helm. |
| SIP Voice Gateway | `sip-voice-gateway` | `sipVoiceGateway` (desactivado por defecto) | Realiza las llamadas telefónicas de OneUptime a través de su propia centralita SIP, con la voz generada en el servidor, para una instalación que no puede llegar a un proveedor de telefonía (consulte [SMS y llamadas en entornos aislados](/docs/self-hosted/air-gapped-sms-and-calls)). Solo se ejecuta si lo activa: `COMPOSE_PROFILES=sip-voice-gateway` con Docker Compose, `sipVoiceGateway.enabled` con Helm. |

Todos los roles de la aplicación son la misma imagen: Docker Compose los ejecuta en un solo contenedor `app`, y el chart de Helm puede ejecutar el worker y el telemetry writer como despliegues propios. Para dimensionar cada nivel, consulta [Dimensionamiento y planificación de capacidad](/docs/installation/sizing).

## Los trabajos en segundo plano

La mayor parte de lo que OneUptime hace por su cuenta se ejecuta como trabajos en segundo plano, a través de colas en PostgreSQL: los avisos de guardia y sus escalados, las comprobaciones de latidos, las notificaciones a suscriptores, los resultados de las sondas, los workflows, los runbooks y las alertas que OneUptime envía a sus administradores maestros sobre sí mismo.

Un servidor procesa las colas salvo que se ejecute con `DISABLE_QUEUE_WORKERS=true`:

- **Docker Compose:** el contenedor `app` las procesa. Con el perfil `worker` de `docker-compose.scale.yml`, define `DISABLE_QUEUE_WORKERS=true`, y los contenedores `worker` las procesan en su lugar.
- **Kubernetes:** los pods `app` las procesan. Con `worker.enabled`, el chart define `DISABLE_QUEUE_WORKERS=true` en los pods `app`, y los pods `<release>-worker` las procesan en su lugar.

`WORKER_QUEUES` nombra las colas de las que un servidor toma trabajos, para que los trabajos que avisan a las personas se ejecuten aparte de la telemetría masiva. A partir del perfil de escala medium, el chart ejecuta pods `<release>-critical-worker`, que se encargan solos de los avisos de guardia y sus escalados, los resultados de las sondas, las evaluaciones de los monitores de telemetría y el seguimiento de los incidentes nuevos (`WORKER_QUEUES=critical`), y los pods `app` y `worker` les dejan esas colas (`WORKER_QUEUES=-critical`): así, una avalancha de telemetría no puede ralentizar los avisos. En Docker Compose, el perfil `critical-worker` de `docker-compose.scale.yml` hace lo mismo.

En la Enterprise Edition, **Admin Dashboard > Estado de OneUptime > Colas en segundo plano** muestra cuántos workers toman los trabajos de cada cola, y la versión que ejecuta cada uno.

### Cuando ningún servidor procesa las colas

Cuando ningún servidor toma trabajos de una cola, sus trabajos esperan y ninguno se ejecuta, pero la cola parece tranquila: de cada trabajo programado solo espera allí una ejecución, la próxima, así que casi nada cuenta como en espera. La parte superior de **Estado de OneUptime**, `npm run doctor` y `HelmChart/Public/diagnose.sh` nombran esas colas, como algo que arreglar cuando entre ellas están los avisos de guardia o las notificaciones. También indican cuándo los trabajos programados de una cola llevan más de cinco minutos de retraso aunque haya un worker conectado, y cuándo las comprobaciones propias de OneUptime, que envían a los administradores maestros sus alertas y sus correos de capacidad, llevan 15 minutos sin ejecutarse.

Para que un servidor vuelva a procesar las colas:

- **Docker Compose:** define `DISABLE_QUEUE_WORKERS=false` en `config.env`, para que el contenedor `app` las procese. O conserva los contenedores `worker`: pon `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` y `COMPOSE_PROFILES=worker` en `config.env`, para que `npm start` y `npm run update` los conserven. Después ejecuta `npm start`. Si los contenedores `worker` se ejecutan, lee su registro con `npm run logs -- worker`.
- **Kubernetes:** averigua por qué los pods worker no toman trabajos:

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  Los pods que se reinician una y otra vez suelen ir cortos de memoria: aumenta `worker.resources` y después ejecuta `helm upgrade`.

Cuando las colas son las que `WORKER_QUEUES=-critical` deja a los workers críticos (`WorkerCritical`, `MonitorIngest`, `TelemetryMonitorEvaluation` y `RecordCreatedFollowUp`), la solución nombra en su lugar a los workers críticos. En Docker Compose, comprueba que `COMPOSE_PROFILES` nombra `critical-worker`, ejecuta `npm start` y lee su registro con `npm run logs -- critical-worker`: los trabajos de esas colas dicen ahí por qué fallan. En Kubernetes, averigua de la misma forma por qué los pods `<release>-critical-worker` no toman trabajos, y en su registro por qué fallan los trabajos de esas colas; aumenta `criticalWorker.resources` para los pods que se reinician una y otra vez. Cuando los workers críticos se retrasan, Estado de OneUptime nombra `CRITICAL_WORKER_REPLICAS` en Docker Compose, y `criticalWorker.keda.maxReplicas` o `criticalWorker.replicaCount` en Kubernetes.

OneUptime cuenta los workers en PostgreSQL, donde cada uno indica cada 30 segundos que toma los trabajos de una cola. Cuando eso no se puede leer, OneUptime lo dice en lugar de dar las colas por sanas: la parte superior de **Estado de OneUptime**, `npm run doctor` y `HelmChart/Public/diagnose.sh` nombran **Workers de colas** como una comprobación que no pudo ejecutarse, y la página Colas en segundo plano muestra sus workers como desconocidos.

### Cuando un trabajo programado se detiene o sigue fallando

OneUptime ejecuta unos 240 trabajos programados en estas colas: los escalados de guardia, las comprobaciones de latidos, la retención, la renovación de certificados y, en la Enterprise Edition, las copias de seguridad. Cada ejecución registra en PostgreSQL cuándo empezó, cuánto tardó y cómo terminó, envíes o no a algún sitio la telemetría propia de OneUptime. **Admin Dashboard > Estado de OneUptime > Trabajos programados** lista cada trabajo, en todas las ediciones, con su programación, su última ejecución, cómo terminó y cuántas ejecuciones seguidas fallaron.

La parte superior de **Estado de OneUptime**, `npm run doctor` y `HelmChart/Public/diagnose.sh` nombran:

- un trabajo que no ha empezado durante tres de sus intervalos: puede que su próxima ejecución no se haya encolado. Un trabajo de una cola que ningún servidor procesa se deja al hallazgo de esa cola, más arriba.
- un trabajo cuyas tres últimas ejecuciones fallaron o se quedaron sin tiempo, con su último error. Una ejecución que falla no se vuelve a ejecutar: la siguiente ejecución programada del trabajo es el reintento.
- un trabajo cuyas tres últimas ejecuciones se omitieron porque su ejecución anterior seguía en marcha: una ejecución tarda más de lo que permite la programación del trabajo, así que el trabajo se ejecuta con menos frecuencia de la que dice su programación.

Un trabajo que no ha empezado, o que sigue fallando, es algo que arreglar cuando es un trabajo de guardia, de escalado o de latidos, y algo que merece un vistazo en los demás casos. Un trabajo que se omite merece un vistazo. De un trabajo que su distribuidor solo ejecuta cuando tiene trabajo, como un trabajo de notificación a los propietarios, nunca se dice que no se ejecuta: se dice de su distribuidor. En una instalación nueva, un trabajo sin ninguna ejecución registrada no se nombra hasta que han pasado tres de sus intervalos.

Un trabajo que se detuvo vuelve a ejecutarse en cuanto se encola su próxima ejecución: cada servidor que procesa las colas encola al arrancar la próxima ejecución de cada trabajo, y vuelve a encolar una ejecución desaparecida en los segundos siguientes a su hora. Registra como error cada ejecución que no pudo encolar, con `Could not queue the run of`. Para ver por qué falla un trabajo, busca el nombre del trabajo en el registro de esos servidores:

- **Docker Compose:** `npm run logs -- app`, o `npm run logs -- worker` cuando los contenedores `worker` procesan las colas.
- **Kubernetes:** `kubectl logs deploy/<release>-app`, o `kubectl logs deploy/<release>-worker` cuando `worker.enabled` está definido.

### Cuando los trabajos en segundo plano siguen fallando

Cada trabajo en segundo plano que falla definitivamente, después de su último intento, se guarda en PostgreSQL por su cola, con sus datos, su último error y las últimas líneas que registró, ambos sin los secretos. Una cola guarda sus últimos 100 trabajos fallidos, `MonitorIngest` y `TelemetryMonitorEvaluation` los últimos 50, y el registro de auditoría más, como se explica más abajo. Una ejecución que se detiene en su límite de tiempo y vuelve dentro de su margen no es un fallo.

**Admin Dashboard > Estado de OneUptime > Colas en segundo plano** lista, en todas las ediciones, los trabajos en segundo plano que fallaron en la última hora: cuántas veces falló cada uno en los últimos 15 minutos y en la hora, cuándo falló por primera y por última vez, y por qué falló la última vez. Solo cuentan los trabajos fallidos que guarda la cola. Cuando 10 o más trabajos de una cola fallaron en los últimos 15 minutos, la parte superior de **Estado de OneUptime**, `npm run doctor` y `HelmChart/Public/diagnose.sh` nombran esa cola, el trabajo que falló el último y su error, como algo que merece un vistazo. En la Enterprise Edition, **Admin Dashboard > Estado de OneUptime > Colas en segundo plano** muestra que esa cola está fallando, y una cola con menos fallos en la última hora, con cuántos. Los trabajos fallidos que guarda una cola, por antiguos que sean, ya no la ponen en rojo.

Para ver por qué fallan los trabajos, lee el error que muestra la lista y después el registro de los servidores que procesan las colas, con los comandos de arriba: cada fallo se registra como `Queue job failed`, con el nombre del trabajo. Arregla lo que nombra el error, a menudo un servidor de correo, un webhook u otro servicio que rechaza a OneUptime. Cuando los trabajos dejan de fallar, los recuentos bajan a medida que pasa la hora.

Cuando lo hayas arreglado, vuelve a ejecutar los trabajos fallidos. Cada trabajo de la lista tiene **Reintentar**, que vuelve a ejecutar una vez cada uno de sus trabajos fallidos, y **Descartar**, que los elimina con sus datos cuando lo confirmas. Ambos actúan sobre todos los trabajos fallidos suyos que guarda la cola, por antiguos que sean. En la Enterprise Edition, **Ver fallos**, junto a una cola en **Colas en segundo plano**, muestra sus trabajos fallidos, con **Reintentar todo** y **Descartar todo**. Solo un administrador maestro puede usarlos, y **Admin Dashboard > Estado de OneUptime > Registro de estado** registra cada uso: quién, qué cola y qué trabajo, y cuántos trabajos. Para esto ya no necesitas el panel de colas (`ENABLE_QUEUE_DASHBOARD`).

### Cuando las entradas del registro de auditoría no se pudieron guardar

Un worker guarda cada entrada del registro de auditoría en ClickHouse. Cuando ClickHouse rechaza la inserción, el trabajo que contiene la entrada se vuelve a intentar durante aproximadamente un día. Un trabajo que sigue fallando se guarda con los trabajos fallidos del registro de auditoría, los 10.000 más recientes, por antiguos que sean: los reinicios, los despliegues y los workers nuevos ya no los eliminan. Sus entradas no se guardan en ningún otro sitio.

Mientras el registro de auditoría guarde alguno, la parte superior de **Estado de OneUptime** y `npm run doctor` lo indican, con al menos cuántas entradas: cada trabajo contiene una entrada o más. Cuando ClickHouse vuelva a aceptar inserciones, por ejemplo cuando su disco tenga espacio, elige **Reintentar** bajo ese hallazgo en la primera página de **Estado de OneUptime**. Cada trabajo se ejecuta una vez más, y sus entradas aparecen en el registro de auditoría en cuanto un worker las guarda, con la hora en que se guardan. En la Enterprise Edition, también lo hace **Reintentar todo** en los fallos de la cola `AuditLogWrite`, en **Colas en segundo plano**. **Descartar** elimina las entradas definitivamente. Solo un administrador maestro puede hacer cualquiera de las dos cosas, y **Admin Dashboard > Estado de OneUptime > Registro de estado** registra cada uso.

### Cuando un proceso se reinicia una y otra vez

Cada proceso de servidor de OneUptime (la aplicación, y el worker, la ingesta y el telemetry writer donde se ejecutan aparte) informa a Valkey cada 10 segundos: su versión, su memoria y cuánto tiempo estuvo bloqueado su bucle de eventos. **Admin Dashboard > Estado de OneUptime > Procesos** los lista, en todas las ediciones, con cómo terminó cada ejecución de las últimas 24 horas: se detuvo, terminó sin un apagado limpio, terminó con un fallo o no pudo arrancar, con la primera línea de su error. Un arranque fallido sigue en la lista durante un día, así que puedes leer por qué incluso después de haberlo arreglado.

La parte superior de **Estado de OneUptime**, `npm run doctor` y `HelmChart/Public/diagnose.sh` indican cuándo:

- un contenedor o un pod se reinició 3 veces o más en una hora después de ejecuciones que terminaron sin un apagado limpio, terminaron con un fallo o no pudieron arrancar. A partir de 10 veces, es algo que arreglar. Una actualización gradual, un escalado horizontal y `docker compose restart` no cuentan: detienen cada proceso limpiamente, o arrancan pods nuevos;
- un proceso usó más del 90 % del límite de memoria de su contenedor en cada uno de sus tres últimos informes o, si es de una versión anterior, que ejecuta Node.js, más del 90 % de su heap;
- el bucle de eventos de un proceso estuvo bloqueado un segundo o más en cada uno de sus tres últimos informes;
- ningún proceso de un rol ha informado durante un rato, y los últimos no se detuvieron limpiamente.

Una ejecución que terminó sin un apagado limpio fue detenida a la fuerza: casi siempre por quedarse sin memoria, a veces por una comprobación de estado fallida o un nodo perdido. Cuando su último uso de memoria fue del 90 % o más, OneUptime dice que probablemente se quedó sin memoria. Para dar más memoria a un proceso:

- **Docker Compose:** Los contenedores de OneUptime no tienen límite de memoria, así que dale más memoria al servidor. En un servidor pequeño, activa en su lugar el perfil de poca RAM: define `ONEUPTIME_COMPOSE_OVERLAY=low-ram` y `SERVER_PRODUCTS=monitoring-and-status-pages` en `config.env` y después ejecuta `npm start`. Con ese perfil, cada contenedor tiene un límite de memoria: para aumentar el de la aplicación, define `mem_limit` en `app` dentro de `docker-compose.override.yml` y después ejecuta `npm start`. Lee lo que registró un contenedor antes de detenerse con `docker compose logs app`.
- **Kubernetes:** aumenta `app.resources.limits.memory` en tus valores (lo mismo bajo `worker`, `telemetryWriter` o `ingest` para esos pods) y después ejecuta `helm upgrade`. Lee lo que registró un pod antes de su último reinicio con `kubectl logs --previous <pod>`.

Con Valkey caído, la página no puede listar los procesos, y Estado de OneUptime los incluye entre las comprobaciones que no pudo ejecutar.

### Cuando partes de OneUptime ejecutan versiones o ajustes distintos

Después de una actualización, una parte de OneUptime que no la siguió sigue ejecutando la versión anterior: un pod nuevo que no puede descargar su imagen deja sirviendo al antiguo, un worker fijado a una etiqueta más antigua, un contenedor que no se volvió a crear, una sonda global o un Runner que iniciaste tú mismo. **Admin Dashboard > Estado de OneUptime > Versiones** lista, en todas las ediciones, la versión, la compilación y la edición de este servidor, cada proceso de servidor, cada sonda global y sus réplicas, cada Runner global, y la versión que informa cada uno de PostgreSQL, ClickHouse y Valkey. Una parte con una versión distinta de la del servidor aparece marcada, con cómo actualizarla.

**Admin Dashboard > Estado de OneUptime > Sondas globales** lista juntos las sondas globales y los Runners globales, en todas las ediciones: si cada uno está conectado, su versión frente a la del servidor y cuándo se vio por última vez. La fila de una sonda global también dice cuándo va con retraso, cuántas de sus réplicas informan, cuántas de ellas tienen problemas, lo ocupadas que están, cuántos resultados descartaron y el escalador automático que las ejecuta. Los hallazgos de Estado de OneUptime que nombran una sonda o un Runner están en su fila, y cada uno abre la vista general, donde está su solución. Mientras Runbooks y Código estén ambos desactivados, ningún trabajo se ejecuta en un Runner, así que no aparece ninguno.

**Admin Dashboard > Estado de OneUptime > Sondas globales** lista, en todas las ediciones, en **Réplicas de sondas**, cada réplica de cada sonda conectada que informó en los últimos 5 minutos, con lo que informó: su versión, cuándo informó por última vez, qué le pasa y desde cuándo está en marcha, cuántas comprobaciones, comprobaciones de navegador sintéticas y sondeos de dispositivos de red ejecuta a la vez de cuántos puede, los resultados en espera de envío y los que descartó desde que arrancó, su bloqueo más largo, su memoria y si puede hacer ping y ejecutar un navegador. El número del que trata un hallazgo de Estado de OneUptime aparece marcado: en rojo donde se perdieron resultados o comprobaciones, en ámbar en los demás casos. Estado de OneUptime lee primero las réplicas de cada sonda global conectada y después las de las sondas personalizadas que informaron por última vez, hasta 200 sondas en total, así que los hallazgos de una sonda global nunca se quedan fuera donde hay muchas sondas personalizadas conectadas.

Cada proceso de servidor también informa de lo que lee de sus propios ajustes. La parte superior de **Estado de OneUptime**, `npm run doctor` y `HelmChart/Public/diagnose.sh` indican cuándo:

- procesos de servidor han ejecutado versiones distintas a la vez durante más de 10 minutos, con los roles y los hosts de cada versión. Una actualización gradual sustituye sus pods en minutos y no se indica;
- un ajuste que todos los procesos deben compartir difiere entre ellos durante más de 10 minutos: `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `DATABASE_NAME`, `CLICKHOUSE_DATABASE`, `HOST` y `HTTP_PROTOCOL`, y `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` entre los procesos de la aplicación, la ingesta y el worker. El hallazgo nombra el ajuste y los procesos de cada lado, nunca un valor. Cada proceso compara una huella con clave, nunca el valor ni un hash simple de él, y las huellas nunca salen del servidor;
- `NODE_TLS_REJECT_UNAUTHORIZED=0`, o un `ENCRYPTION_SECRET` de los que trae OneUptime, está definido en algunos procesos y no en otros, con sus nombres, sea cual sea el proceso que responde;
- un ajuste tiene un valor no válido en algún proceso, con los roles que usan en su lugar su valor predeterminado, como `DATABASE_MAX_OPEN_CONNECTIONS (worker)`;
- una sonda global conectada ejecuta una versión que dista una versión menor o más de la del servidor, después de que la versión del servidor lleve 10 minutos en ejecución, o sus réplicas han ejecutado versiones distintas a la vez durante 10 minutos. Las compilaciones preliminares y de prueba del servidor no se comparan.

Para llevar todas las partes a una misma versión y a los mismos ajustes:

- **Docker Compose:** define cada ajuste una sola vez en `config.env`, quítalo de cualquier `docker-compose.override.yml` que lo defina para un servicio, y ejecuta `npm start`. Vuelve a crear cada contenedor con la versión que nombra `config.env` (`APP_TAG`). `npm run update` también actualiza las sondas y el Runner que ejecuta Docker Compose.
- **Kubernetes:** define cada ajuste una sola vez para todos los componentes en tus valores, no en el `extraEnv` de un componente, y ejecuta `helm upgrade`. Cuando los pods nuevos no sustituyen a los antiguos, `kubectl rollout status deployment/<name>` y `kubectl describe pod <pod>` muestran por qué. Los pods que conservaron un valor antiguo de un Secret que cambiaste toman el nuevo cuando se reinician: `kubectl rollout restart deployment/<name>`.
- **Una sonda o un Runner que iniciaste tú mismo:** descarga `oneuptime/probe:<release>` o `oneuptime/runner:<release>` para la versión del servidor, y vuelve a iniciarlo.

## Conexiones que salen de tu red

Se hacen cinco conexiones a menos que cambies un ajuste:

- Una vez al día, la aplicación pregunta a la API de GitHub (`api.github.com`) si hay una versión más reciente. También lee los avisos de seguridad que ha publicado OneUptime, para que tus administradores maestros sepan cuándo alguno afecta a la versión que ejecutas ([Comprobaciones de actualizaciones y seguridad](/docs/self-hosted/update-checks)). Para desactivarlo, establece `updateCheck.disabled: true` en el chart de Helm, o `DISABLE_UPDATE_CHECK=true` en `config.env` con Docker Compose.
- Una vez al día, la aplicación comunica a `oneuptime.com` la dirección de tu instalación y la versión que ejecuta, para que OneUptime sepa qué instalaciones siguen ejecutando una versión con un problema de seguridad. No se envía nada sobre tus usuarios, proyectos o datos de monitorización. Para desactivarlo, establece `instanceCheckIn.disabled: true` en el chart de Helm, o `DISABLE_INSTANCE_CHECK_IN=true` en `config.env` con Docker Compose.
- Registrarse con «Notificarme sobre parches de seguridad y nuevas versiones» marcado, como está al principio, envía a `oneuptime.com` el nombre y el correo de la persona, la empresa y el teléfono que haya indicado, y la dirección y la versión de tu instalación. Desmárcalo en una red sin acceso a internet. Con la llamada diaria de arriba desactivada, el formulario ya no lo ofrece y no se envía nada.
- En Kubernetes, las sondas recurren a los resolutores públicos `8.8.8.8` y `1.1.1.1` después del DNS de tu propio clúster. Establece `dnsConfig.nameservers` en `[]` para que todas las consultas se queden en tu propio DNS.
- Cada sonda pregunta a google.com, facebook.com, microsoft.com, youtube.com y apple.com si sigue llegando a internet: al arrancar, cada diez minutos y tras una comprobación fallida de una dirección pública ([Cuando una sonda pierde su acceso a internet](/docs/probe/custom-probe#cuando-una-sonda-pierde-su-acceso-a-internet)). Para desactivarlo, establece `probes.<name>.internetAccessCheckEnabled: false` en el chart de Helm, o `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` en `config.env` con Docker Compose.

Todo lo demás solo se conecta hacia fuera cuando lo activas, y cada conexión tiene una página que indica las direcciones exactas que hay que permitir:

| Conexión saliente | Se usa para | Dónde leer más |
| --- | --- | --- |
| Correo (SMTP, o la API de SendGrid) | Notificaciones e invitaciones | [SMTP](/docs/emails/smtp) |
| Twilio | SMS y llamadas telefónicas | [Integración con Twilio](/docs/self-hosted/twilio-integration) |
| El relé de push de OneUptime, Expo o el servidor de push de un teléfono sin Google | Notificaciones push móviles | [Notificaciones push](/docs/self-hosted/push-notifications) |
| Slack y Microsoft Teams | Notificaciones y acciones en el espacio de trabajo | [Integración con Slack](/docs/self-hosted/slack-integration) |
| Un proveedor de LLM, como OpenAI, Anthropic, Microsoft Foundry o un modelo que ejecutas tú mismo | OneUptime AI | [Proveedores de LLM](/docs/ai/llm-provider) |
| `oneuptime.com` | Activar una licencia Enterprise en línea | [Edición Enterprise](/docs/self-hosted/enterprise) |
| Let's Encrypt | Certificados que OneUptime pide por su cuenta: para la dirección de tu instalación con `PROVISION_SSL=true` (`ssl.provision` en el chart de Helm) y para los dominios propios de las páginas de estado | [Certificados de páginas de estado](/docs/status-pages/branding-and-domains#certificados-ssl) |
| El emisor de un certificado, en la dirección que el certificado indica | Preguntar si ha revocado el certificado de una dirección `https` que comprueba uno de tus monitores | [Monitor de certificado SSL](/docs/monitor/ssl-certificate-monitor) |
| Actualizaciones de firmas de ClamAV, desde `database.clamav.net` | Análisis de malware de los archivos que envían las personas, cuando activas el ClamAV incluido con OneUptime | [Análisis de malware](/docs/forms/sharing-and-security#análisis-de-malware) |
| La URL de latido que definas, como la de un monitor de solicitudes entrantes en OneUptime Cloud | Avisar a alguien fuera de OneUptime cuando OneUptime, sus bases de datos o sus workers se detienen | [Vigilar OneUptime desde fuera](/docs/installation/docker-compose#vigilar-oneuptime-desde-fuera) |

Las conexiones en sentido contrario – SendGrid entregando correo entrante, Slack y Microsoft Teams devolviendo llamadas – necesitan que el ingress sea accesible desde internet. Qué direcciones privadas pueden alcanzar la aplicación y las sondas lo decides tú: consulta [Acceso a red privada](/docs/self-hosted/private-network-access).

El logotipo de OneUptime va dentro de cada correo que envía OneUptime, así que se ve incluso en una red sin acceso a internet, y abrir un correo no le pide nada a ningún otro host. Un logotipo que subes tú también va dentro del correo: tu propio logotipo cuando es un PNG, JPEG o GIF, y el logotipo de una página de estado cuando es un PNG, JPEG, GIF, WebP o SVG, que OneUptime convierte en una imagen del tamaño de la cabecera del correo. Cualquier otra imagen que subas se muestra desde tu URL de OneUptime, a la que deben poder acceder quienes lean esos correos, y lo mismo pasa con el logotipo SVG de una página de estado cuyas palabras son texto y no formas.

## Próximos pasos

:::cards
- [Docker Compose](/docs/installation/docker-compose): Instala todos los componentes en una sola máquina.
- [Dimensionamiento y planificación de capacidad](/docs/installation/sizing): Cuánta CPU, memoria y disco necesita cada nivel.
- [Sondas personalizadas](/docs/probe/custom-probe): Ejecuta una sonda dentro de otra red.
- [Edición Enterprise](/docs/self-hosted/enterprise): Qué añaden las imágenes Enterprise y cómo funcionan las licencias.
:::
