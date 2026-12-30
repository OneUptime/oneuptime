# Recuperación ante desastres

Lo que pierdes con un disco, un volumen o un servidor entero, cuántos datos puede perder cada forma de hacer copias de seguridad, cuánto tarda una restauración y cómo comprobar que tus copias se restauran antes de necesitarlas. Los comandos son los de OneUptime 18.4, sus scripts y su chart de Helm.

:::cards
- [Qué guarda cada volumen](#qué-guarda-cada-volumen): Lo que cuesta perderlo, cómo recuperarse y si OneUptime te avisa.
- [Cuánto puede perder una copia de seguridad](#cuánto-puede-perder-una-copia-de-seguridad): El punto de recuperación y un tiempo de recuperación orientativo de cada forma de hacer copias.
- [Ensayar una restauración](#ensayar-una-restauración): Restaura una copia donde no sustituya nada, compruébala y mide cuánto tarda.
- [Guardar esto fuera del servidor](#guardar-esto-fuera-del-servidor): Las copias de seguridad, las claves y la licencia.
- [Cuándo activar VALKEY_APPEND_ONLY](#cuándo-activar-valkey_append_only): Rara vez, y solo donde funciona un Valkey. Su reinicio no pierde ningún trabajo en cola.
:::

## Qué guarda cada volumen

OneUptime guarda sus datos en dos almacenes de datos. PostgreSQL guarda todo lo que configuras: si lo pierdes sin una copia de seguridad, empiezas de nuevo desde cero. ClickHouse guarda la telemetría, sin la que OneUptime puede funcionar. Donde también funciona un Valkey, como en Kubernetes, guarda cachés, contadores y bloqueos, que OneUptime vuelve a crear.

### Volúmenes en Docker Compose

Docker Compose guarda cada almacén de datos en un volumen de Docker que lleva el nombre del proyecto: `oneuptime_` y el nombre del volumen, salvo que hayas cambiado `COMPOSE_PROJECT_NAME`. `docker volume ls` los lista.

| Volumen | Qué guarda | Lo que cuesta perderlo | Cómo recuperarse | ¿Te avisa OneUptime? |
| --- | --- | --- | --- | --- |
| `oneuptime_postgres` | Todo lo que configuras: proyectos, monitores, incidentes, políticas de guardia, páginas de estado, usuarios, archivos subidos y los propios ajustes del servidor. | Todo. OneUptime vuelve a empezar como un servidor nuevo, sin cuentas. | Restaura la última copia con `npm run restore` (consulta [Copia de seguridad y restauración](/docs/installation/docker-compose#copia-de-seguridad-y-restauración)), o la de la Edición Enterprise (consulta [Restaurar una copia de seguridad](/docs/installation/backups#restaurar-una-copia-de-seguridad)). | No: muestra su página de registro, como hace un servidor nuevo. Mientras PostgreSQL no responde, **Estado de OneUptime** enumera **PostgreSQL** (`postgres`). |
| `oneuptime_postgres-17` | Los datos de PostgreSQL 17, una vez que `npm run upgrade-postgres` ha movido allí todo lo que guardaba `oneuptime_postgres`: entonces `config.env` dice `POSTGRES_VOLUME=postgres-17`. | Todo, como perder `oneuptime_postgres` antes del traslado. Hasta que elimines `oneuptime_postgres`, este conserva los datos de antes del traslado, sin lo que se escribió después. | Restaura la última copia con `npm run restore`, como para `oneuptime_postgres`. | No, como para `oneuptime_postgres`. |
| `oneuptime_clickhouse` | Registros, métricas, trazas, excepciones y registros de monitores, y los metadatos de las tablas que guarda ClickHouse Keeper, que ClickHouse necesita para escribir en ellas. | El historial de telemetría. OneUptime crea tablas vacías al arrancar, y guarda la telemetría nueva a partir de entonces. | Restaura una copia de seguridad de ClickHouse (consulta [Restaurar ClickHouse en el servidor nuevo](/docs/installation/move#restaurar-clickhouse-en-el-servidor-nuevo)), o empieza con tablas vacías. | No. Mientras ClickHouse no responde: **ClickHouse** (`clickhouse`). Cuando su disco se llena: **Disco de ClickHouse** (`clickhouse-disk`). |
| `oneuptime_valkey` | Nada, salvo que funcione un Valkey, con `ha` en `COMPOSE_PROFILES`, y `VALKEY_APPEND_ONLY=yes`: entonces, la caché de OneUptime. | Como mucho, contadores como los de los límites de frecuencia: los trabajos que esperan ejecutarse, y todo lo demás que no debe perderse, están en PostgreSQL. | Nada que restaurar. OneUptime vuelve a llenar su caché. | No. Mientras Valkey no responde: **Valkey** (`valkey`). Cuando no puede escribir en el volumen: **Persistencia de Valkey** (`valkey-persistence-failed`). |
| `oneuptime_clamav` | Las firmas de malware de ClamAV, cuando `COMPOSE_PROFILES=clamav` lo ejecuta. | Una nueva descarga de las firmas. Las subidas se rechazan hasta que ClamAV responde. | Nada que restaurar: ClamAV las descarga al arrancar. | No. |
| `oneuptime_sip-voice-gateway-voices` | Las voces de Piper que se colocaron en él para el SIP Voice Gateway, cuando `COMPOSE_PROFILES=sip-voice-gateway` lo ejecuta. | Esas voces. El gateway pronuncia sus llamadas con eSpeak-NG, que incluye su imagen, hasta que se vuelvan a colocar en él. | Vuelva a colocar en él los archivos `.onnx` de Piper y sus archivos `.onnx.json` (consulte [SMS y llamadas en entornos aislados](/docs/self-hosted/air-gapped-sms-and-calls)). | No. |
| `oneuptime_telemetry-wal` | Los registros, las métricas y las trazas que la aplicación aceptó y aún no ha escrito en ClickHouse, los de cada contenedor de la aplicación en una carpeta propia. Está vacío salvo mientras ClickHouse no está disponible o está ocupado. | Esa telemetría, aunque a sus emisores se les dijo que se había recibido. Mientras ClickHouse responde, nada: la aplicación escribe en ClickHouse lo que acepta en cuestión de segundos. | Nada que restaurar: Docker vuelve a crear el volumen en el siguiente `npm start`. Un contenedor que arranca escribe en ClickHouse lo que dejaron en él los contenedores que se detuvieron. | No. Mientras ClickHouse no responde: **ClickHouse** (`clickhouse`). |
| `oneuptime_browser-runner-key` | La clave por la que `probe-1` y `browser-runner` se reconocen, que se crea de nuevo en cada arranque. | Nada. | Nada que restaurar. | No. |

Sin Valkey, la `app` guarda en su propia memoria lo que guardaría Valkey. Lo escribe en PostgreSQL cuando se detiene, así que al reiniciar o actualizar OneUptime no se pierde nada. Si se la mata o su servidor falla, se avisa igualmente a todos a quienes iba a avisar: solo se pierden los últimos segundos de algunos recuentos, y quien estuviera iniciando sesión en ese momento empieza de nuevo. Si más adelante das a OneUptime un Valkey, o lo vuelves a desactivar, los recuentos se trasladan también, y lo que no debe perderse se queda en PostgreSQL.

Dos cosas de la carpeta `oneuptime` importan lo mismo:

- **`config.env`** guarda `ENCRYPTION_SECRET` y las demás claves, salvo que OneUptime lea alguna de un archivo, como el que nombra `ENCRYPTION_SECRET_FILE`: ese archivo importa lo mismo. OneUptime no arranca con una base de datos cifrada con otro `ENCRYPTION_SECRET`, y su registro y `npm run doctor` dicen por qué. Con una base de datos de antes de que OneUptime comprobara su clave, arranca, las credenciales que guarda se leen vacías, los inicios de sesión con contraseña fallan y **Estado de OneUptime** enumera **Secreto de cifrado** (`encryption-secret-mismatch`). Consulta [Secretos](/docs/self-hosted/secrets).
- **`Backups`** guarda las copias de seguridad que hace `npm run backup`. Un disco que falla se las lleva consigo, salvo que se hayan copiado fuera del servidor.

### Volúmenes en Kubernetes

El chart guarda cada almacén de datos en un PersistentVolumeClaim, donde `<release>` es el nombre de tu release. `kubectl get pvc -n <namespace>` los lista.

| Volumen | Qué guarda | Lo que cuesta perderlo | Cómo recuperarse | ¿Te avisa OneUptime? |
| --- | --- | --- | --- | --- |
| `data-<release>-postgresql-0` | El PostgreSQL integrado: todo lo que configuras, como en Docker Compose. | Todo. OneUptime vuelve a empezar como un servidor nuevo, sin cuentas. | Restaura la última copia: la instantánea del volumen de tu nube, un volcado (consulta [Restaurar el PostgreSQL integrado desde un volcado](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump)), o la copia de la Edición Enterprise (consulta [Restaurar una copia de seguridad](/docs/installation/backups#restaurar-una-copia-de-seguridad)). | No, como en Docker Compose. Mientras PostgreSQL no responde: **PostgreSQL** (`postgres`). |
| `data-<release>-clickhouse-shard0-0` | El ClickHouse integrado: la telemetría, y los metadatos de las tablas que guarda su Keeper. | El historial de telemetría. | Restaura una copia de seguridad de ClickHouse: la de la Edición Enterprise, o la propia de ClickHouse (consulta [Restaurar ClickHouse en Kubernetes](/docs/installation/move#restaurar-clickhouse-en-kubernetes)). O empieza con tablas vacías, que el Job de migración crea en el siguiente `helm upgrade`. | No. Mientras ClickHouse no responde: **ClickHouse** (`clickhouse`). Cuando su disco se llena: **Disco de ClickHouse** (`clickhouse-disk`). |
| `data-<release>-valkey-0` | Solo con `valkey.master.persistence.enabled`: la caché de OneUptime. | Como mucho, contadores como los de los límites de frecuencia: los trabajos que esperan ejecutarse, y todo lo demás que no debe perderse, están en PostgreSQL. | Nada que restaurar. | No. Mientras no responde: **Valkey** (`valkey`). |
| `<release>-postgresql-cnpg-1`, `-2`, `-3` | Con CloudNativePG: una copia de PostgreSQL por cada instancia. | Uno: nada, ya que los demás guardan los mismos datos. Perder el del primario puede perder las últimas escrituras que los standbys aún no habían recibido. Todos: todo. | Uno: CloudNativePG vuelve a construir la instancia a partir de las demás. Todos: restaura una instantánea de volumen (consulta [Restaurar el clúster de CloudNativePG desde una instantánea de volumen](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot)). | No. Mientras PostgreSQL no responde: **PostgreSQL** (`postgres`). |
| `data-volume-template-chi-…`, uno por cada réplica de ClickHouse | Con el operador de Altinity: una copia de la telemetría por cada réplica. | Uno: nada, mientras la otra réplica guarde los mismos datos. Todos: el historial de telemetría. | Uno: cuando la réplica funcione en un volumen nuevo, comprueba que se ha puesto al día en **Estado de OneUptime > ClickHouse**. Todos: como con el ClickHouse integrado. | **Estado de OneUptime > ClickHouse** enumera una réplica que va por detrás o que falta (Edición Enterprise). |
| `data-<release>-clickhouse-keeper-0`, `-1`, `-2` | Con el operador de Altinity: ClickHouse Keeper, que guarda los metadatos de las tablas replicadas. | Uno: nada, ya que los otros dos siguen de acuerdo. Más de uno: las tablas de ClickHouse pueden pasar a solo lectura, y la telemetría nueva no se guarda. | Uno: el nuevo se pone al día a partir de los otros dos. Más de uno: cuando Keeper funcione, ejecuta [`SYSTEM RESTORE REPLICA`](https://clickhouse.com/docs/sql-reference/statements/system#restore-replica) en cada tabla de solo lectura. | **Estado de OneUptime > ClickHouse** muestra las réplicas de solo lectura y la conexión con Keeper (Edición Enterprise). |

Las claves no están en un volumen: el chart las guarda en el Secret `<release>-secrets`, salvo que las definas en tus valores. `helm uninstall` deja ese Secret y los volúmenes en su sitio, y eliminar el namespace elimina ambos. Guarda una copia de las claves fuera del clúster: consulta [Guardar tus claves](/docs/installation/kubernetes#guardar-tus-claves).

La telemetría que los pods de la aplicación y los de ingesta aceptaron y aún no han escrito en ClickHouse tampoco está en ningún volumen: los pods de un Deployment no conservan disco. Cuando un pod se detiene mientras ClickHouse no está disponible, entrega esas filas a otro pod de su Deployment, que las guarda en su propio registro y las escribe en ClickHouse en cuanto puede. Un pod que se detiene cuando no hay otro en marcha, o al que se detiene antes de que termine, las pierde.

## Cuánto puede perder una copia de seguridad

Una restauración devuelve los datos al momento en que se hizo su copia, y pierde lo que se escribió después: el tiempo entre dos copias es lo que puedes perder, tu punto de recuperación. Cuánto tarda una restauración, tu tiempo de recuperación, depende del tamaño de los datos y de tus discos.

| Cómo haces las copias | Punto de recuperación: lo que puede perder una restauración | Tiempo de recuperación, orientativo |
| --- | --- | --- |
| `npm run backup`, cada noche (Docker Compose) | Hasta un día: se ejecuta a las 03:00, hora de este servidor (`BACKUP_AT`). Solo PostgreSQL, salvo que también hagas copia de ClickHouse. Cuando se pierde el servidor, solo quedan las copias que se copiaron fuera de él. | Traer la copia de vuelta, la restauración de PostgreSQL (más abajo) y unos minutos para detener OneUptime y volver a iniciarlo. |
| Las copias de seguridad de la Edición Enterprise | Hasta el tiempo entre dos copias, de una hora a una semana (**Con qué frecuencia**), más el tiempo que tarda una copia. | La descarga de la copia desde tu almacenamiento, la restauración de PostgreSQL (más abajo) y la restauración de ClickHouse, que vuelve a copiar su copia de seguridad. |
| Instantáneas de volumen de CloudNativePG (Kubernetes) | Hasta el tiempo entre dos instantáneas: un día con la programación de [Hacer copias de seguridad de tus datos](/docs/installation/kubernetes#hacer-copias-de-seguridad-de-tus-datos). Solo PostgreSQL. | Normalmente minutos, sea cual sea el tamaño: el volumen del clúster nuevo se crea a partir de la instantánea. |
| Las instantáneas de los volúmenes de tu nube | Hasta el tiempo entre dos instantáneas. | Normalmente minutos, sea cual sea el tamaño: cada volumen se crea a partir de su instantánea. |
| Un volcado del PostgreSQL integrado del chart, hecho a mano | Todo lo que haya desde la última vez que hiciste uno. | Traer la copia de vuelta, la restauración de PostgreSQL (más abajo) y el tiempo para detener OneUptime y volver a iniciarlo. |

Como referencia, con `pg_restore` en un solo trabajo, como lo ejecuta `npm run restore`, en un servidor en la nube ocupado, con almacenamiento SSD y PostgreSQL 15: las 1200 tablas de OneUptime y sus 4900 índices, sin filas, tardaron un minuto y medio, y una tabla de 2,5 GB con tres índices, un volcado de 370 MB, tardó un minuto. Así que cuenta unos minutos, y medio minuto más por cada GB de base de datos. Las tablas con muchos índices, y los discos más lentos, tardan más. En algunas nubes, un volumen creado a partir de una instantánea lee despacio al principio, hasta que sus datos se han traído de la instantánea. Tus propias cifras salen de un ensayo: consulta [Ensayar una restauración](#ensayar-una-restauración).

### Sin recuperación a un momento dado

Ninguna edición de OneUptime tiene recuperación a un momento dado. Todas las formas anteriores devuelven los datos al momento en que se hizo su copia o su instantánea, nunca a un momento entre dos copias. Para restaurar PostgreSQL a cualquier momento, su registro de escritura anticipada (WAL) tiene que archivarse a medida que se escribe, y OneUptime no lo configura:

- **Un PostgreSQL propio**, con [pgBackRest](https://pgbackrest.org) o [WAL-G](https://github.com/wal-g/wal-g) archivando su WAL en un almacenamiento fuera de su servidor.
- **Un PostgreSQL gestionado**, como Amazon RDS, Google Cloud SQL o Azure Database for PostgreSQL, que mantiene la recuperación a un momento dado durante tantos días como elijas. Consulta [A un PostgreSQL gestionado](/docs/installation/move#a-un-postgresql-gestionado).
- **CloudNativePG con el [plugin Barman Cloud](https://cloudnative-pg.io/plugin-barman-cloud/)**, que archiva el WAL en un almacenamiento de objetos. El chart no lo configura.

ClickHouse tampoco tiene recuperación a un momento dado: una copia de seguridad de ClickHouse refleja el momento en que se hizo.

### PostgreSQL y ClickHouse se copian en momentos distintos

`npm run backup` y la Edición Enterprise hacen primero la copia de PostgreSQL y después la de ClickHouse. La copia de PostgreSQL refleja el momento en que empezó su volcado. La copia de ClickHouse empieza cuando el volcado ha terminado, y recoge cada tabla tal como estaba cuando ClickHouse la leyó. Así que ClickHouse guarda algo más: la telemetría y los registros de monitores de los minutos que tardó el volcado, medio minuto para la tabla de 2,5 GB de arriba. Las instantáneas de dos volúmenes están tan separadas como los momentos en que se hicieron, salvo que tu almacenamiento las haga juntas. Docker Compose suele guardar ambos volúmenes en un mismo disco, y una instantánea de ese disco los toma a ambos en un mismo momento.

Restauradas juntas, las dos siguen funcionando juntas: la telemetría de esos minutos puede nombrar monitores, incidentes o servicios que el PostgreSQL restaurado no tiene. Si restauras solo PostgreSQL, ClickHouse conserva la telemetría escrita desde la copia, de monitores y servicios que puede que ya no existan.

## Ensayar una restauración

Hasta que una copia de seguridad se ha restaurado, no sabes si se puede restaurar. Restaura una donde no sustituya nada, comprueba lo que contiene y mide cuánto tarda: ese tiempo es la mayor parte de tu tiempo de recuperación. Hazlo en cuanto tus copias funcionen, después de cada actualización mayor y cada pocos meses.

### Ensayar en Docker Compose

`npm run restore` restaura en una base de datos de otro nombre mientras OneUptime sigue funcionando con la suya. Ejecútalo sin `--with-clickhouse`, que sustituiría las tablas de ClickHouse. Entre ensayos, `npm run backup -- --verify`, o `BACKUP_VERIFY=weekly` en `config.env`, restaura el volcado en un PostgreSQL temporal y dice si se restaura: consulta [Comprueba que una copia de seguridad se restaura](/docs/installation/docker-compose#comprueba-que-una-copia-de-seguridad-se-restaura).

:::steps
#### Apuntar la restauración a una base de datos provisional

En `config.env`, define `DATABASE_RESTORE_NAME` como el nombre de una base de datos que no exista:

```bash title="config.env"
DATABASE_RESTORE_NAME=oneuptimedb_rehearsal
```

#### Restaurar en ella la copia más reciente

```bash
time npm run restore
```

Antes de que pregunte, comprueba que nombra `oneuptimedb_rehearsal` como base de datos de destino. El comando verifica que el `ENCRYPTION_SECRET` de `config.env` es la clave con la que se hizo la copia (con `ENCRYPTION_SECRET_FILE` definido, no puede, y lo dice), restaura la copia en `oneuptimedb_rehearsal` y deja OneUptime funcionando. Para ensayar la copia que sacaste del servidor, ponla primero en la carpeta `Backups` y nómbrala: `npm run restore -- db-<date>T<time>Z-v<version>.backup`.

#### Comprobar lo que contiene la base de datos provisional

```bash
echo 'SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d oneuptimedb_rehearsal'
```

Los recuentos son los del día en que se hizo la copia.

#### Eliminar la base de datos provisional

```bash
echo 'DROP DATABASE "oneuptimedb_rehearsal"' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d postgres'
```

Después, vuelve a definir `DATABASE_RESTORE_NAME` en `config.env` como `oneuptimedb`, o como tu `DATABASE_NAME` si lo cambiaste.
:::

Una vez al año, ensaya la pérdida del servidor entero: en otro servidor, sigue [De Docker Compose a Docker Compose](/docs/installation/move#de-docker-compose-a-docker-compose) solo con lo que guardas fuera del servidor.

### Ensayar las copias de seguridad de la Edición Enterprise

Ensaya en una instalación de staging, nunca en producción: una restauración sustituye los datos de la instalación en la que se ejecuta. Staging restaura la copia desde un almacenamiento propio, así que conserva sus propios ajustes de copia de seguridad y nunca hace copias en tu almacenamiento de producción. Entre ensayos, el [simulacro de restauración](/docs/installation/backups#simulacros-de-restauración) semanal restaura la copia más reciente en bases de datos temporales junto a las activas, y Configuración del servidor muestra cuándo salió bien uno por última vez.

:::steps
#### Copiar una copia de seguridad a un almacenamiento propio

Elige una copia en producción, por ejemplo la más reciente en **Ajustes → Copias de seguridad**, y copia su carpeta, `oneuptime/backups/<backup>/` con todo lo que contiene, desde tu destino a un bucket o contenedor que no se use para nada más, en la misma ruta. Así la instalación de staging lee y escribe allí, nunca en tus copias de producción.

#### Instalar un OneUptime de staging

Instala la Edición Enterprise en otro servidor o clúster, con la versión que hizo la copia o una más reciente, con el `ENCRYPTION_SECRET` de producción (consulta [Trasladar OneUptime](/docs/installation/move)). Una restauración no necesita licencia, así que una instalación nueva en su periodo de prueba puede restaurar.

#### Restaurar la copia en staging

En **Ajustes → Copias de seguridad** de staging, configura como destino su propio bucket. La copia aparece allí: restáurala como explica [Restaurar una copia de seguridad](/docs/installation/backups#restaurar-una-copia-de-seguridad) y anota cuánto tarda.

#### Comprobar staging y después eliminarlo

Inicia sesión con una cuenta de producción, busca tus monitores y abre **Estado de OneUptime**: no muestra ningún hallazgo **Secreto de cifrado**. La restauración conservó los propios ajustes de copia de seguridad de staging, así que staging nunca hizo copias en tu almacenamiento de producción. Desinstálalo y elimina su bucket.
:::

### Ensayar en Kubernetes

- **El PostgreSQL integrado:** restaura un volcado en una base de datos nueva junto a la de OneUptime, que sigue funcionando: ejecuta los pasos 2 y 3 de [Restaurar el PostgreSQL integrado desde un volcado](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump), comprueba las filas y después elimina la base de datos nueva.
- **CloudNativePG:** restaura una instantánea de volumen en un clúster propio, junto al de OneUptime: ejecuta los pasos 1 y 2 de [Restaurar el clúster de CloudNativePG desde una instantánea de volumen](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot), compara sus datos con los de OneUptime y después elimina ese clúster: `kubectl delete cluster <release>-postgresql-check -n <namespace>`.

## Guardar esto fuera del servidor

Una copia en el propio disco del servidor se pierde con ese disco. Guarda esto en otro lugar, como otra región u otra cuenta de nube:

- **Las copias de seguridad.** En Docker Compose, `BACKUP_OFFSITE_DESTINATION` copia cada una fuera del servidor: consulta [Copia las copias de seguridad fuera del servidor](/docs/installation/docker-compose#copia-las-copias-de-seguridad-fuera-del-servidor). La Edición Enterprise escribe sus copias en el almacenamiento que elijas: elige un almacenamiento que no esté en el mismo servidor o clúster. Guarda las instantáneas de tu nube en otra región u otra cuenta donde tu nube lo permita.
- **Las claves.** En Docker Compose, `config.env`: `BACKUP_OFFSITE_INCLUDE_CONFIG=true` lo copia junto a cada copia de seguridad, cifrado con una frase de contraseña que guardas en otro lugar, como un gestor de contraseñas. Una clave que OneUptime lee de un archivo (consulta [Leer secretos desde archivos](/docs/self-hosted/hardening#leer-secretos-desde-archivos)) no está en esa copia: guarda también el archivo. En Kubernetes, tus valores y el Secret `<release>-secrets`: consulta [Copiar los valores y las claves](/docs/installation/move#copiar-los-valores-y-las-claves). Sin `ENCRYPTION_SECRET`, OneUptime no arranca con una base de datos restaurada.
- **El destino de las copias.** En la Edición Enterprise, el bucket, su región o endpoint, y una clave que pueda leerlo. OneUptime los guarda en la base de datos que restauran las copias, así que una instalación nueva los necesita de otro lugar para encontrar las copias.
- **La licencia.** Guarda tu clave de licencia: una base de datos restaurada recupera su licencia, y una nueva y vacía necesita la clave para activarse. Un token de licencia sin conexión solo funciona en la instalación para la que se emitió. Consulta [Licencias](/docs/self-hosted/enterprise#licencias).

### Continuidad de la licencia Enterprise sin conexión en una recuperación ante desastres

El `instanceId` de una instalación Enterprise está en PostgreSQL (`GlobalConfig`), y cada token de licencia sin conexión firmado está vinculado a ese `instanceId`:

- Restauración en frío (copia de seguridad o instantánea de PostgreSQL): restaurar PostgreSQL en un servidor o clúster de reemplazo restaura el `instanceId` original. El token de licencia sin conexión de producción (tanto si se restauró en PostgreSQL como si se monta mediante `enterpriseLicense.offlineToken.existingSecret` / `ENTERPRISE_LICENSE_TOKEN_FILE`) sigue siendo válido inmediatamente después de la restauración.
- Instalación en espera, o «warm standby» (base de datos PostgreSQL aparte y vacía): una instalación en espera inicializada desde cero genera un `instanceId` distinto. Dale su propio token sin conexión si funciona antes de la conmutación por error, o haz que apunte a una copia replicada o restaurada del PostgreSQL de producción, para que herede el `instanceId` de producción cuando se promueva.
- Consulta [Licencias sin conexión declarativas con GitOps](/docs/self-hosted/enterprise#licencias-sin-conexión-declarativas-con-gitops) para la rotación del Secret de Kubernetes y los tokens que no son de producción.

## Cuándo activar VALKEY_APPEND_ONLY

Rara vez, y solo donde funciona un Valkey: en Kubernetes, o en Docker Compose con `ha` en `COMPOSE_PROFILES`. Sin uno, el ajuste no hace nada. Valkey guarda la caché de OneUptime, además de contadores y bloqueos de corta duración. Tal como se entrega, no guarda nada en disco, así que un reinicio, por un reinicio del servidor, una actualización de su imagen o un fallo, lo vacía, y OneUptime lo vuelve a llenar sobre la marcha. Los trabajos que esperan ejecutarse están en PostgreSQL, así que no se pierde ninguno.

Actívalo para conservar los contadores, como los de los límites de frecuencia, tras un reinicio. En Docker Compose, defínelo en `config.env` y luego ejecuta `npm start`:

```bash title="config.env"
VALKEY_APPEND_ONLY=yes
```

Valkey escribe entonces un archivo de solo anexado en su volumen, con un segundo de retraso como máximo, que ocupa espacio en disco hasta aproximadamente `VALKEY_MAX_MEMORY`, y memoria para la copia que hace al reescribir el archivo. En Kubernetes, `valkey.master.persistence.enabled: true` hace lo mismo.

Cuando Valkey no puede escribir su archivo, **Estado de OneUptime** enumera **Persistencia de Valkey** (`valkey-persistence-failed`).

## Próximos pasos

:::cards
- [Copia de seguridad y restauración](/docs/installation/docker-compose#copia-de-seguridad-y-restauración): `npm run backup` y `npm run restore` en Docker Compose.
- [Copias de seguridad](/docs/installation/backups): Las copias de seguridad de la Edición Enterprise, según una programación, en un almacenamiento propio.
- [Trasladar OneUptime](/docs/installation/move): Restaura una instalación en un servidor o clúster nuevo.
:::
