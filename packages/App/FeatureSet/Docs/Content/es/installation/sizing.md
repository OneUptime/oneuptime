# Dimensionamiento y planificación de capacidad

Planifica la CPU, la memoria y el disco de un OneUptime autoalojado en Kubernetes con el [chart de Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime). Dimensiona por separado los tres almacenes de datos – **ClickHouse**, **PostgreSQL** y **Valkey** – y la aplicación, parte de uno de los niveles de abajo y ajusta cuando tengas cifras reales.

> [!IMPORTANT]
> Los valores predeterminados del chart no son un dimensionamiento de producción. Sin un perfil `scale`, los servicios que ejecuta solicitan **poca CPU y memoria**, unas 2 CPU y 4 GiB en total, y PostgreSQL y ClickHouse no reciben límite de memoria y sí volúmenes pequeños de **25 Gi**, para que el chart se instale en cualquier clúster. Para algo más que una prueba, define el perfil `scale` y los volúmenes que los [niveles iniciales](#niveles-iniciales) dan para tu telemetría.

¿Usas en cambio la instalación con Docker Compose en un solo servidor? Su dimensionamiento es más sencillo: consulta los [requisitos](/docs/installation/docker-compose#requisitos) (se recomiendan 16 GB de memoria, 8 núcleos y 400 GB de disco).

:::cards
- [Qué hace crecer cada almacén de datos](#qué-hace-crecer-cada-almacén-de-datos): Tres almacenes que crecen con tres cosas distintas.
- [Niveles iniciales](#niveles-iniciales): El perfil `scale` y los volúmenes para tu telemetría.
- [Alta disponibilidad](#alta-disponibilidad): Réplicas y conmutación por error para cada almacén.
- [Retención](#la-retención-y-cómo-afecta-al-almacenamiento): El ajuste que multiplica tu disco.
:::

## Dimensiona tu instalación

:::steps
1. Averigua cuánta telemetría envías: los GB de registros, métricas y trazas al día. Mídela en una instalación pequeña si puedes.
2. Decide cuántos días conservarla. La retención multiplica el disco de ClickHouse (consulta [Retención](#la-retención-y-cómo-afecta-al-almacenamiento)).
3. Calcula el disco de ClickHouse con la [fórmula de almacenamiento](#fórmula-de-almacenamiento), y luego el de PostgreSQL y el de Valkey a partir de sus propias secciones.
4. Busca tu telemetría y tu retención en los [niveles iniciales](#niveles-iniciales), y define en tus valores de Helm el perfil `scale` y los volúmenes que indican.
5. Activa la [alta disponibilidad](#alta-disponibilidad) en los almacenes que la necesiten, y luego observa el uso real y ajusta.
:::

## Qué hace crecer cada almacén de datos

OneUptime necesita tres almacenes de datos en producción. Cada uno crece con algo distinto, así que dimensiónalos por separado.

```mermaid title="Con qué crece cada almacén de datos"
flowchart TB
    Tel["Registros,<br/>métricas, trazas"] -->|"tasa de<br/>ingesta ×<br/>retención"| CH[("ClickHouse")]
    State["Monitores,<br/>incidentes,<br/>usuarios, colas<br/>de trabajos"] -->|"número de<br/>entidades,<br/>historial<br/>y trabajos"| PG[("PostgreSQL")]
    Work["Caché,<br/>contadores,<br/>bloqueos"] -->|"actividad"| VK[("Valkey")]
```

| Almacén | Qué guarda | Qué determina su tamaño |
| --- | --- | --- |
| **ClickHouse** | Toda la telemetría – registros, métricas, trazas, excepciones, perfiles | La telemetría: **tasa de ingesta × retención**. Es ~95 % de tu almacenamiento y el coste principal. |
| **PostgreSQL** | Configuración y estado – monitores, incidentes, alertas, usuarios, equipos, proyectos, workflows, páginas de estado, paneles. Las colas de los trabajos en segundo plano | **El número de entidades y el historial**, no el volumen de telemetría. Crece despacio. Sus escrituras crecen con los trabajos. |
| **Valkey** | Caché, contadores, bloqueos y actualizaciones en vivo | **La actividad**: peticiones, inicios de sesión y páginas abiertas a la vez. Limitado por la memoria y modesto. No es una fuente de verdad. |

OneUptime nunca necesita almacenamiento de objetos (S3, MinIO) para funcionar. Con el chart de Helm, ClickHouse puede guardar la telemetría antigua en un bucket propio de S3, GCS o Azure, como su capa fría: consulta [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Las copias de seguridad en almacenamiento de objetos también necesitan un bucket: el plugin Barman Cloud para CloudNativePG, o [clickhouse-backup](https://github.com/Altinity/clickhouse-backup) para ClickHouse. La copia de seguridad de CloudNativePG propia del chart (`postgresOperator.cnpg.backup`) toma instantáneas de volumen y no necesita almacenamiento de objetos. CloudNativePG nunca borra las instantáneas antiguas: elimínalas tú mismo, o no dejarán de crecer.

## ClickHouse – el factor principal

Casi todo tu almacenamiento y buena parte de tu memoria van a ClickHouse, porque allí vive cada línea de registro, punto de métrica, span de traza y excepción.

### Fórmula de almacenamiento

```text
ClickHouse disk ≈ (daily raw telemetry GB ÷ compression) × (retention days + 1) × replicas × 1.3 (headroom)
```

El día de más está en el disco antes del borrado de cada medianoche (consulta [Retención](#la-retención-y-cómo-afecta-al-almacenamiento)). La compresión depende de la señal; los [niveles iniciales](#niveles-iniciales) toman 3, una mezcla de registros y métricas:

| Señal | Compresión típica | Qué la cambia |
| --- | --- | --- |
| Registros | Aproximadamente 5:1 | Los registros se comprimen bien. |
| Métricas | Aproximadamente 2:1 | Una alta **cardinalidad** de etiquetas infla el disco y la memoria más rápido que el volumen bruto. Mantén baja la cardinalidad de las etiquetas. |
| Trazas | Entre ambos | Los atributos de span que envías. |

### Ejemplo práctico

Una flota de **10 clústeres**, cada uno con unos 10 nodos y 100 pods que registran a nivel INFO, produce aproximadamente **50–150 GB de registros sin procesar por clúster en 30 días** (unos 1,7–5 GB al día por clúster). En toda la flota, sumando métricas y trazas y tras la compresión, prevé aproximadamente **5–15 GB al día de telemetría comprimida**.

| Retención | Una réplica | 2 réplicas + 30 % de margen |
| --- | --- | --- |
| 30 días | ~150–450 GB | **~0,4–1,2 TB** |
| 90 días | ~0,45–1,35 TB | **~1,2–3,5 TB** |

El almacenamiento crece **de forma lineal con la retención**: una ventana de 90 días cuesta unas tres veces lo que una de 30.

Una vez que el servidor está en marcha, **Admin Dashboard → Estado de OneUptime → Capacidad** muestra lo lleno que está el disco de ClickHouse, sus últimos 30 días y cuándo se llenará, y los administradores maestros reciben un correo al 80 %, o cuando se prevé que se llene en 14 días, y de nuevo al 90 %. Consulta [Disco de ClickHouse](/docs/self-hosted/clickhouse-disk).

### Memoria y tipo de disco

- **Usa NVMe o SSD.** La telemetría es intensiva en escritura, con ráfagas de lecturas de agregación; ClickHouse sufre en discos giratorios.
- **Dale a ClickHouse memoria de sobra.** Las consultas de agregación consumen mucha memoria. Como regla general, dimensiona la memoria al 25–50 % de tus datos comprimidos *calientes* (consultados recientemente), con un mínimo práctico de 16 GB para cualquier flota de producción real.
- **Vigila la cardinalidad de las métricas.** Es la mayor palanca individual sobre la memoria y el disco de ClickHouse. Impón convenciones de etiquetas de baja cardinalidad allí donde recoges métricas, y observa el número de series activas.

## PostgreSQL – configuración y estado

PostgreSQL guarda tu configuración y tu estado operativo, no la telemetría, así que crece despacio y se mantiene pequeño junto a ClickHouse. Incluso las instalaciones grandes suelen quedarse en decenas de GB. El volumen predeterminado de **25 Gi** basta para instalaciones pequeñas; prevé 50–100 GB para las más grandes, con margen para el historial de incidentes y alertas.

También contiene las colas de los trabajos en segundo plano de OneUptime: los resultados de las sondas, los avisos de guardia, las notificaciones, los flujos de trabajo y los trabajos programados. Cada trabajo es una fila que se escribe al encolarse, se modifica cuando un worker lo toma y cuando termina, y se borra más tarde. Por eso las escrituras de PostgreSQL crecen con el número de comprobaciones que hacen tus monitores: ponlo en un SSD. Cada servidor que procesa las colas mantiene además una conexión abierta, por la que se entera de los trabajos nuevos. Mientras los workers van al día, las colas ocupan poco, porque cada una guarda solo sus últimos trabajos terminados. Cuando se retrasan, o ningún servidor procesa una cola, sus trabajos se acumulan en el disco de PostgreSQL hasta que se ejecutan: consulta [Cuando ningún servidor procesa las colas](/docs/self-hosted/architecture#cuando-ningún-servidor-procesa-las-colas).

Los incidentes y las alertas resueltos se quedan hasta que cada proyecto elige cuánto tiempo conservarlos. Para someter todos los proyectos a un límite, fija **Conservar como máximo** en **Admin Dashboard → Ajustes → Servidor → Retención de datos**: consulta [Un límite para todo el servidor](/docs/incidents/settings#un-límite-para-todo-el-servidor).

Con muchas réplicas de app, workers y sondas, las conexiones a la base de datos pueden agotarse antes que el almacenamiento. Cada pod abre hasta 50 conexiones de forma predeterminada, y el PostgreSQL incluido admite 500. Justo para esto, el chart incluye un pooler de conexiones **PgBouncer** opcional (`pgbouncer.enabled`): actívalo en instalaciones con muchas réplicas.

## Valkey – caché, contadores y bloqueos

La capa de caché ejecuta [Valkey](https://valkey.io), el fork de Redis 7.2 con licencia BSD, como caché y para contadores como los de los límites de frecuencia, bloqueos y actualizaciones en vivo. Cualquier servidor compatible con el protocolo Redis puede sustituirlo, y el dimensionamiento de abajo se aplica igual. Está **limitado por la memoria**, y la persistencia está **desactivada de forma predeterminada**: no es una fuente de verdad y se puede reconstruir. Los trabajos en segundo plano esperan en PostgreSQL, así que su acumulación no lo llena; 2–8 GB de memoria cubren la mayoría de las instalaciones. El chart le da un límite de memoria de 4 Gi y limita sus datos al 75 % de ese límite, 3 GiB (`valkey.maxmemory`), donde rechaza las escrituras. Su política de expulsión es `noeviction`, así que vigila su memoria: cuando se llena, nadie puede iniciar sesión.

## Cómputo de la aplicación

Además de los almacenes de datos, dimensiona las cargas de trabajo sin estado. Hasta que fijes sus `resources`, cada una se ejecuta con **solicitudes pequeñas y un límite de memoria**: 4 Gi para la app, cada sonda y su `browser-runner`, 3 Gi para los workers y el telemetry writer, y 2 Gi para la pasarela de entrada, sin límite de CPU. Lo que fijes en los `resources` de una carga de trabajo sustituye todo esto, así que fija sus solicitudes y su límite juntos. Cada una se ejecuta con una réplica, salvo el telemetry writer, que tiene dos.

| Carga de trabajo | Clave de valores | Crece con |
| --- | --- | --- |
| App: panel, API e ingesta | `app` | Los usuarios, las llamadas a la API y la telemetría entrante |
| Workers, cuando están separados de la app | `worker` | La telemetría y el procesamiento de tareas en segundo plano |
| Sondas | `probes` | El número de monitores activos |
| Pasarela de entrada | `nginx` | El volumen de solicitudes |
| Telemetry writer, cuando está activado | `telemetryWriter` | No con la carga: agrupa cada inserción de telemetría en ClickHouse, así que se dimensiona según lo que ClickHouse puede asumir |

El límite de memoria de su contenedor (`resources.limits.memory`) es lo máximo que puede usar cada una: Kubernetes detiene y reinicia la que necesita más. Suba el límite para darle más memoria. Ninguna ejecuta ya Node.js, así que no hay heap que dimensionar, y `NODE_OPTIONS` no cambia nada.

El chart incluye **KEDA**, para que la app, los workers, las sondas y el Runner global escalen según su cola de trabajo pendiente. Activa `keda.enabled` junto con el `keda.enabled` propio de cada servicio (por ejemplo, `app.keda.enabled`). Con un perfil `scale`, basta con `keda.enabled` para los workers, los workers críticos, el telemetry writer y la capa de ingesta que ejecuta el perfil: su propio `keda.enabled` viene sin definir, y `false` deja a cualquiera de ellos fuera de KEDA. En un clúster que todavía no tiene KEDA, la misma instalación lo trae: consulta la [guía de KEDA](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Keda.md) del chart. Los servicios que KEDA no gestiona pueden usar en su lugar un escalador automático por CPU o memoria (`autoscaling`).

No necesitas configurar sesiones persistentes (sticky sessions) para las réplicas de la app. Una página abre sus actualizaciones en vivo como un único WebSocket: una sola solicitud, tras la cual la conexión se queda con el pod de la app que la respondió. En una red que bloquea los WebSockets, el navegador recurre a HTTP long-polling, cuyas solicitudes deben llegar todas al mismo pod de la app, y la pasarela de entrada las mantiene en uno: su respuesta a la primera establece la cookie `oneuptime_realtime_route`, que nombra el pod de la app que respondió, y las solicitudes posteriores de la página van a ese pod mientras siga en marcha. Lo hace a través de sus grupos de conexiones a la app: con `nginx.upstreamKeepalive.enabled: false`, envía cada solicitud a cualquier pod de la app, y el long-polling solo funciona con una réplica de la app. Si tu propio controlador de ingress envía las solicitudes a la app en lugar de la pasarela (`nginx.enabled: false`), configura allí afinidad por cookie para `/realtime`.

## Ejecutar muchos monitores

Cada worker de cada sonda pide a los pods de la aplicación, por lotes, los monitores que toca comprobar, y cada monitor pendiente va a exactamente uno de ellos. Todos los monitores que se comprueban cada minuto vencen a la vez al comienzo de cada minuto, así que lo que importa es lo rápido que se reparten los monitores de un minuto entero. Los que se comprueban con menos frecuencia tienen cada uno su propio minuto en su intervalo, así que un minuto trae solo una parte de ellos: consulte [Cuándo comprueban las sondas](/docs/monitor/criteria-and-statuses#cuándo-comprueban-las-sondas). Las cifras de abajo se midieron antes de eso, con 39.700 monitores (28.200 comprobados cada minuto y 11.500 cada cinco minutos, todos en el mismo) en una sonda de 20 réplicas, con cada sentencia de la base de datos 50 o 100 ms más lenta que en una máquina sin carga, como en una base de datos ocupada.

### Repartir los monitores en lotes más grandes

Sube el límite de recogida de cada sonda (`monitorFetchLimit` en el chart de Helm, `PROBE_MONITOR_FETCH_LIMIT` en los demás casos) de 10 a 50. Cada petición reparte entonces cinco veces más monitores por más o menos el mismo coste. Con tres pods de la aplicación y sentencias 50 ms más lentas, los 28.200 monitores de cada minuto se repartieron en 19 segundos, frente a 44 con un límite de 10, y los 39.700 que vencen cada cinco minutos en 19 segundos, frente a 57. Una réplica de la sonda ejecuta entonces hasta workers × límite de recogida comprobaciones a la vez, 150 con 3 workers: dale la memoria para ellas, o añade réplicas.

```yaml
probes:
  one:
    monitoringWorkers: 3
    monitorFetchLimit: 50
```

### Dejar el límite de planificación en su valor por defecto

`PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` (`app.probeSchedulingMaxConcurrentRequests`) es cuántas peticiones de sondas atiende a la vez cada pod de la aplicación: una quinta parte de su pool de la base de datos, 10 de 50. Cada pod tiene el suyo, así que los pods de la aplicación que añades traen el suyo. Con los 39.700 pendientes a la vez y sentencias 100 ms más lentas, una sonda recibió 313 monitores por segundo de un pod de la aplicación, 659 de tres y 763 de seis, y subir el límite a 20 añadió un 7 %. Una sonda sola puede usar todas las plazas de un pod, y las sondas que compiten se las reparten de forma justa. Las ejecuciones de Test Monitor tienen 2 plazas propias, así que una prueba llega a una sonda dentro de su ciclo de diez segundos, por ocupados que estén los monitores. Sube el límite solo si las peticiones de sondas esperan una plaza una y otra vez mientras la base de datos tiene margen, y sube con él el pool de la base de datos del pod.

### Una sonda o muchas

Pon cada monitor en las sondas desde las que necesita comprobar. Cada monitor pendiente va a una sola réplica de su sonda, por muchas réplicas que pidan a la vez, así que una sonda con muchas réplicas se mantiene al día igual que muchas sondas. Cuando los monitores van con retraso y ninguna petición espera una plaza, faltan sondas: añade réplicas, o deja que KEDA escale cada sonda según los monitores que tiene pendientes.

### Escalar según lo que esperan las sondas

`/metrics/probe-scheduling`, en el puerto de la aplicación, suma la vista de cada pod de la aplicación del último minuto. Escala los pods de la aplicación según su `queueDepth` con KEDA, además de por CPU y memoria, y avisa cuando los monitores se reparten con retraso:

```yaml
keda:
  enabled: true
app:
  keda:
    enabled: true
    probeSchedulingQueueDepthThreshold: 5
```

| Campo | Qué indica |
| --- | --- |
| `queueDepth` | Las peticiones de sondas que esperan una plaza ahora, en todos los pods de la aplicación. Por encima de 0 durante minutos: añade pods de la aplicación. |
| `slotWaitP95Ms` | Cuánto esperaron las peticiones una plaza, en el pod de la aplicación más ocupado. |
| `refusalsPerMinute` | Las peticiones de sondas a las que se respondió que el servidor estaba ocupado. |
| `reconnectsAskedPerMinute` | Las respuestas que pidieron a la conexión de una sonda que se volviera a conectar, para que su siguiente petición pueda ir a otro pod de la aplicación: unas pocas por segundo mientras un pod de la aplicación va atrasado. Por encima de 0 durante minutos: añade pods de la aplicación. |
| `dispatchLagP95Seconds` | Con cuánto retraso se repartieron los monitores, desde el momento en que su intervalo los hizo vencer. Cerca de tu intervalo más corto mientras ninguna petición espera: añade réplicas de sondas. |
| `monitorsLateByAnIntervalPerMinute` | Los monitores repartidos con un intervalo entero de retraso: comprobaciones que se saltaron. |
| `monitorTestWaitP95Seconds` | Cuánto esperaron las ejecuciones de Test Monitor a una sonda. |

## Niveles iniciales

Busca la telemetría que envías al día y cuánto tiempo la conservas, y define en tus valores de Helm el perfil `scale` y los volúmenes de esa fila. Un volumen marcado como «el del perfil» es el que el perfil da a una instalación nueva; define tú mismo los demás, como `clickhouse.persistence.size` y `postgresql.primary.persistence.size`. La [página de dimensionamiento](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/sizing.md) del chart de Helm tiene la misma tabla, con todo lo que ejecuta cada perfil.

| Telemetría al día, antes de la compresión | Se conserva | `scale` | Volumen de ClickHouse | Volumen de PostgreSQL | Los pods solicitan, como mínimo | Docker Compose |
| --- | --- | --- | --- | --- | --- | --- |
| Hasta 7 GB | 15 días | `small` | 50Gi, el del perfil | 25Gi, el del perfil | 2.0 CPU, 4.1 GiB | `docker-compose.yml` |
| Hasta 7 GB | 30 días | `small` | 100Gi | 25Gi, el del perfil | 2.0 CPU, 4.1 GiB | `docker-compose.yml` |
| Hasta 30 GB | 15 días | `medium` | 200Gi, el del perfil | 100Gi, el del perfil | 9.9 CPU, 19.8 GiB | `docker-compose.yml` y `docker-compose.scale.yml` |
| Hasta 30 GB | 30 días | `medium` | 400Gi | 100Gi, el del perfil | 9.9 CPU, 19.8 GiB | `docker-compose.yml` y `docker-compose.scale.yml` |
| Hasta 30 GB | 90 días | `medium` | 1200Gi | 100Gi, el del perfil | 9.9 CPU, 19.8 GiB | `docker-compose.yml` y `docker-compose.scale.yml` |
| Hasta 100 GB | 30 días | `large` | 1Ti en cada uno de 2 shards, el del perfil | 500Gi, el del perfil | 44.3 CPU, 131.3 GiB | Ninguno |
| Hasta 100 GB | 90 días | `large` | 2Ti en cada uno de 2 shards | 500Gi, el del perfil | 44.3 CPU, 131.3 GiB | Ninguno |
| Hasta 400 GB | 90 días | `petabyte` | 4Ti en cada uno de 4 shards, el del perfil | 2Ti, el del perfil | 119.0 CPU, 348.0 GiB | Ninguno |

Los volúmenes de ClickHouse salen de la [fórmula de almacenamiento](#fórmula-de-almacenamiento), no de una instalación medida: vigila tu propio disco y ajusta, como dice [Mide antes de comprometerte](#mide-antes-de-comprometerte). Las filas `large` y `petabyte` necesitan `highAvailability: true` en una instalación nueva: ejecuta ClickHouse en el operador Altinity, con los shards del perfil y dos réplicas de cada uno. Sus volúmenes son los de cada réplica, definidos como `clickhouseOperator.altinity.persistence.size`, y el de PostgreSQL como `postgresOperator.cnpg.persistence.size`.

Las solicitudes son lo que solicitan los pods de OneUptime y las bases de datos integradas con el mínimo de pods, antes de que el escalado automático añada alguno. Con `highAvailability`, los operadores ejecutan las bases de datos en más pods, cada uno con su propia solicitud: tres instancias de PostgreSQL, dos réplicas de cada shard de ClickHouse y tres nodos de ClickHouse Keeper. Docker Compose lo ejecuta todo en un solo servidor, así que llega hasta `medium`, con los archivos que nombra la fila (consulta [Docker Compose](/docs/installation/docker-compose)).

Un perfil solo dimensiona volúmenes nuevos. En una instalación que ya tiene sus volúmenes, define el tamaño mayor y ejecuta `helm upgrade`: el chart amplía cada volumen en su sitio, donde su clase de almacenamiento lo permite.

Cada pod que recibe telemetría también la escribe en un registro en el disco de su nodo hasta que ClickHouse la ha almacenado. Si los nodos tienen discos pequeños o lentos, da un volumen a ese registro: define `telemetryWal.volume` del chart como `claim`, con una `telemetryWal.storageClass` más rápida, o como `memory`. La [página de configuración](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#telemetrys-write-ahead-log) del chart los compara.

Estos niveles dimensionan el backend de OneUptime. El agente que instalas en cada clúster monitorizado se trata en la página [Agente de Kubernetes](/docs/telemetry/kubernetes-agent), que también muestra cómo reducir el volumen de datos que envía.

## Alta disponibilidad

Los almacenes de datos integrados del chart se ejecutan de forma predeterminada como **instancias únicas**, con cualquier perfil `scale`. En una instalación nueva, `highAvailability: true` da alta disponibilidad a PostgreSQL y ClickHouse con un solo ajuste:

| Almacén | Para alta disponibilidad |
| --- | --- |
| **PostgreSQL** | `highAvailability: true` lo ejecuta en el operador [CloudNativePG](https://cloudnative-pg.io) incluido (`postgresOperator.cnpg.enabled`) con **3 instancias** (`postgresOperator.cnpg.instances`): un primario y dos réplicas en espera activa, con conmutación por error automática. |
| **ClickHouse** | `highAvailability: true` lo ejecuta en el operador [Altinity](https://github.com/Altinity/clickhouse-operator) incluido (`clickhouseOperator.altinity.enabled`) con **2 o más réplicas por shard** (`clickhouseOperator.altinity.cluster.replicasCount`). Su ClickHouse Keeper incluido se ejecuta en **3 nodos** para el quórum. Añade shards (`shardsCount`) cuando el disco o la memoria de un nodo sea el límite. |
| **Valkey** | El chart no replica Valkey: la caché sigue siendo un **único pod**. Para una caché con conmutación por error, apunta OneUptime a un Redis o Valkey propio con Sentinel (`externalValkey.sentinel`), o al endpoint principal de un servicio gestionado (`externalValkey`), no a uno en modo clúster. |

> [!WARNING]
> `highAvailability: true` no mueve datos. En una instalación existente, las bases de datos de instancia única se quedan donde están, y las notas de instalación muestran la actualización que traslada cada una a su operador, como describen las guías del chart – para [PostgreSQL](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md) y para [ClickHouse](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md). Activar tú mismo cualquiera de los dos operadores iniciaría una base de datos nueva y vacía, así que el chart lo rechaza hasta que los datos se trasladen.

## La retención y cómo afecta al almacenamiento

La retención de la telemetría es un **TTL de ClickHouse contado en días**. Todas las ediciones tienen el valor predeterminado del proyecto, en **Ajustes del proyecto > Telemetría y APM > Retención de datos** (**Retención predeterminada (días)**); cuando no hay nada configurado, es de 15 días. La [Enterprise Edition](/docs/self-hosted/enterprise) añade anulaciones: por señal (registros, trazas, métricas, perfiles), por severidad del registro y estado de la traza, y por servicio o recurso.

Los registros, las métricas, las trazas, las excepciones y los perfiles se borran día a día, en la primera medianoche (hora del servidor de ClickHouse) tras el fin de su retención, lo que evita que ClickHouse reescriba cada día de ellos cada pocas horas mientras caduca. Cada retención va por su cuenta: las trazas con errores que se conservan 90 días no mantienen en disco el resto de las trazas de su día. Justo antes de medianoche, sigue en disco hasta un día más que la ventana de retención: dimensiona los registros, las métricas, las trazas, las excepciones y los perfiles para **días de retención + 1**.

Como la retención multiplica el almacenamiento de ClickHouse, decídela antes de dimensionar el disco. Para guardar la telemetría antigua en un almacenamiento más barato, el chart de Helm puede moverla a un bucket propio de S3, GCS o Azure a medida que ClickHouse llena su volumen: consulta [S3 / GCS / Azure Cold Tiering](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#s3--gcs--azure-cold-tiering). Para una retención de cumplimiento de varios años, amplía la ventana de retención y dimensiona en consecuencia el almacenamiento de ClickHouse, o su bucket, o exporta a un archivo externo de tu elección.

## Mide antes de comprometerte

El volumen de telemetría varía enormemente según el detalle de los registros de las aplicaciones, el número de namespaces, el intervalo de recogida y si hay registro DEBUG activado en alguna parte. Toma los niveles de arriba como puntos de partida: **recoge datos de tu entorno durante al menos cuatro semanas**, mide los GB reales al día de cada señal y luego dimensiona la retención y el almacenamiento con datos reales.

Cuando OneUptime ya está en marcha, **Admin Dashboard → Estado de OneUptime → Capacidad** lo mide por ti, en **Plan de capacidad**. Suma la telemetría que ocupó cada uno de los últimos 30 días, calcula en cuánto se estabiliza el disco de ClickHouse y lee las comprobaciones de capacidad. Los niveles de arriba dicen por dónde empezar, no lo máximo que admite un perfil. El plan solo se guía por ellos donde no se eligió ningún perfil; nombra uno mayor en cuanto algo va justo en el servidor: un límite casi alcanzado, o telemetría rechazada porque llega más rápido de lo que ClickHouse la guarda. Dice qué midió y en qué días, e imprime el cambio: en Kubernetes, un `helm upgrade` que define `scale` y, cuando el volumen de ClickHouse no tiene espacio para una vez y media lo que ocupan sus datos al estabilizarse, el tamaño del volumen; en Docker Compose, las líneas de `config.env` que añadir antes de `npm start`.

## Próximos pasos

:::cards
- [Docker Compose](/docs/installation/docker-compose): Requisitos para una instalación en un solo servidor.
- [Arquitectura autoalojada](/docs/self-hosted/architecture): Cómo encajan los componentes.
- [Agente de Kubernetes](/docs/telemetry/kubernetes-agent): El recolector que envía la telemetría de un clúster.
- [Enterprise Edition](/docs/self-hosted/enterprise): Las anulaciones de retención y las demás funciones Enterprise.
:::
