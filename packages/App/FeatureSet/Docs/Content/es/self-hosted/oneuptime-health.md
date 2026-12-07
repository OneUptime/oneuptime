# Estado de OneUptime

OneUptime se comprueba a sí mismo cada 5 minutos: sus bases de datos, sus trabajos en segundo plano, sus sondas, su dirección y sus ajustes. Lo que requiere atención aparece al principio de **Estado de OneUptime**, en el Admin Dashboard, lo más grave primero. En el servidor, `npm run doctor` en Docker Compose, y `helm test` y `diagnose.sh` en Kubernetes, muestran los mismos hallazgos. Cada hallazgo enlaza con su sección de esta página, o con la guía que lo trata por completo.

:::cards
- [Antes de empezar](#antes-de-empezar): Dónde se listan los hallazgos y los comandos que usa esta página.
- [Almacenes de datos que no responden](#almacenes-de-datos-que-no-responden): PostgreSQL, ClickHouse y Valkey.
- [Salud de PostgreSQL](#salud-de-postgresql): Las conexiones, el pool de OneUptime, las esperas de bloqueo, las transacciones largas, las tablas hinchadas, la edad de los ID de transacción, el disco y los slots de replicación, la réplica de lectura, un pooler y el certificado TLS de PostgreSQL.
- [Salud de Valkey](#salud-de-valkey): Su política de expulsión, su memoria, sus conexiones y el guardado en disco.
- [Salud de ClickHouse](#salud-de-clickhouse): Las inserciones rechazadas, las mutaciones, las partes, su disco y su esquema.
- [Telemetría y relojes](#telemetría-y-relojes): La telemetría rechazada y los relojes que no coinciden.
- [Sondas](#sondas): El agrupamiento, los pings, el navegador sintético y las réplicas.
- [Address and certificates](#dirección-y-certificados): Visitor addresses, live updates, the proxy in front of OneUptime, TLS, your own certificate authority and custom domains' certificates.
- [Ajustes, licencia y mensajería](#ajustes-licencia-y-mensajería): Las variables de entorno, las migraciones de arranque, la autenticación de dos factores de los administradores maestros, la licencia Enterprise, los canales de mensajería y los personalizados, y Slack y Microsoft Teams.
- [Seen from the host and the cluster](#seen-from-the-host-and-the-cluster): What the scheduled doctor found on the server or in the cluster, and when its reports stop.
- [Comprobaciones que no se pudieron ejecutar](#comprobaciones-que-no-se-pudieron-ejecutar): Cuando OneUptime no pudo leer lo que comprueba.
- [Hallazgos con una guía propia](#hallazgos-con-una-guía-propia): Las migraciones y las actualizaciones, los trabajos en segundo plano y programados, los procesos y las versiones, las inserciones rechazadas y la retención de ClickHouse, los secretos, el latido, la red, los callbacks de Twilio y las actualizaciones.
:::

## Antes de empezar

Los comandos de Docker Compose se ejecutan en el servidor, en la carpeta en la que se instaló OneUptime. Los comandos de Kubernetes usan el nombre de release `my-oneuptime`, como en [Kubernetes y Helm](/docs/installation/kubernetes): pon el tuyo en su lugar y añade `-n <namespace>` a cada uno cuando OneUptime no se ejecute en el namespace actual de kubectl. Llegan al PostgreSQL, el ClickHouse y el Valkey que vienen con OneUptime. Si usas los tuyos, ejecuta las mismas consultas con tu propio cliente.

:::tabs
@tab Docker Compose
```bash
# What OneUptime says is wrong, with each fix
npm run doctor

# The containers, and the last lines of one's log
npm run ps
npm run logs --services=app
```
@tab Kubernetes
```bash
# What OneUptime says is wrong, with each fix
helm test my-oneuptime --logs

# The pods, and the last lines of one's log
kubectl get pods
kubectl logs deploy/my-oneuptime-app --tail=200
```

`diagnose.sh` muestra lo mismo, y además comprueba los pods, los volúmenes y el ingress: consulta [Solución de problemas](/docs/installation/kubernetes#solución-de-problemas).
:::

## Almacenes de datos que no responden

### PostgreSQL no responde

PostgreSQL guarda los proyectos, los monitores, los incidentes, las páginas de estado y los usuarios. Mientras no responde, OneUptime no puede leer ni guardar nada. Las causas habituales, de la más probable a la menos: su contenedor o su pod se detuvo o se reinicia una y otra vez, su disco está lleno, la contraseña con la que se conecta OneUptime no es la de PostgreSQL, se quedó sin memoria o todas las conexiones están ocupadas.

Cuando el hallazgo dice que el disco de PostgreSQL está lleno, consulta [Disco de PostgreSQL](#disco-de-postgresql). Cuando dice que el pool de OneUptime está lleno mientras PostgreSQL responde, PostgreSQL está en marcha: consulta [Pool de conexiones de PostgreSQL](#pool-de-conexiones-de-postgresql).

:::tabs
@tab Docker Compose
Comprueba si se está ejecutando y lee por qué se detuvo:

```bash
npm run ps
npm run logs --services=postgres
df -h
```

Un disco lleno: libera espacio en el servidor y luego ejecuta `npm start`. `password authentication failed` en el registro: vuelve a poner en `DATABASE_PASSWORD`, en `config.env`, la contraseña con la que se creó PostgreSQL, y luego ejecuta `npm start`. Si no, ejecuta `npm start` para volver a iniciarlo.
@tab Kubernetes
Comprueba si se está ejecutando y lee por qué se detuvo:

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

`OOMKilled` en `kubectl describe`: aumenta `postgresql.primary.resources.limits.memory` en tus valores de Helm. Un disco lleno: aumenta `postgresql.primary.persistence.size`. Luego ejecuta `helm upgrade`. Con tu propio PostgreSQL (`externalPostgres`), comprueba que se está ejecutando y que este clúster puede llegar a él.
:::

### ClickHouse no responde

ClickHouse guarda los registros, las métricas, las trazas y los resultados de los monitores. Mientras no responde, no se guarda nada de eso. Las causas habituales: su contenedor o su pod se detuvo, su disco está lleno o se quedó sin memoria.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs --services=clickhouse
df -h
```

Un disco lleno: libera espacio en el servidor y activa la depuración automática en la página **ClickHouse** de Estado de OneUptime; luego ejecuta `npm start`.
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

`OOMKilled` en `kubectl describe`: aumenta `clickhouse.resources.limits.memory`. Un disco lleno: aumenta `clickhouse.persistence.size`. Luego ejecuta `helm upgrade`.
:::

### Valkey no responde

Valkey guarda las colas de los trabajos en segundo plano y las actualizaciones en vivo. Mientras no responde, los trabajos en segundo plano y las actualizaciones en vivo se detienen. Cuando las colas se ejecutan en un Valkey propio (`VALKEY_QUEUE_HOST`, o `valkey.queue.enabled` en los valores de Helm), el hallazgo dice **Valkey de colas**, y la ingesta de telemetría y las actualizaciones de las sondas también se detienen. Las causas habituales: su contenedor o su pod se detuvo, se quedó sin memoria o la contraseña con la que se conecta OneUptime no es la de Valkey.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs --services=valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

El último comando responde `PONG` cuando Valkey funciona. Ejecuta `npm start` para volver a iniciarlo. Con tu propio Valkey, comprueba que `VALKEY_HOST` y `VALKEY_QUEUE_HOST`, en `config.env`, lo indican y que el servidor puede llegar a él.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0 my-oneuptime-valkey-queue-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

Solo hay un pod `my-oneuptime-valkey-queue-0` con `valkey.queue.enabled`. `OOMKilled` en `kubectl describe pod`: aumenta `valkey.master.resources.limits.memory` (`valkey.queue.master.resources.limits.memory` para el Valkey de colas) y luego ejecuta `helm upgrade`.
:::

## Salud de PostgreSQL

### Conexiones de PostgreSQL

PostgreSQL está cerca de `max_connections`. Cuando todas las conexiones están ocupadas, rechaza las nuevas, y las solicitudes y los trabajos en segundo plano fallan.

OneUptime Health counts every connection against what OneUptime's role can open, and judges it by one rule in its findings, on **Health > Capacity** and in its emails, and in the outage notifications. From 80% it is worth a look: Capacity says it is near its limit and emails the master admins. From 90% it is something to fix: the Capacity email is marked critical, and an outage notification goes out. The notification says it is over once the count is back under 80%.

:::tabs
@tab Docker Compose
Mira quién ocupa las conexiones:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Usa PgBouncer: inicia el perfil `pgbouncer` de `docker-compose.scale.yml`, con `DATABASE_HOST=pgbouncer` y `DATABASE_PORT=6432` en `config.env`. O aumenta `POSTGRES_MAX_CONNECTIONS` en `config.env`. Luego ejecuta `npm start`.
@tab Kubernetes
Mira quién ocupa las conexiones:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Define `pgbouncer.enabled: true` en tus valores de Helm. O aumenta `max_connections` de PostgreSQL y reduce `deployment.databaseMaxOpenConnections`, las conexiones que abre cada pod. Luego ejecuta `helm upgrade`.
:::

### Pool de conexiones de PostgreSQL

Cada proceso de OneUptime abre como mucho un número fijo de conexiones a PostgreSQL, su pool: 50 de forma predeterminada. El pool estaba lleno al empezar la comprobación y al terminar, y hubo consultas que esperaron una conexión. Una consulta que espera demasiado falla. La causa habitual son consultas lentas o bloqueadas que retienen sus conexiones: **Esperas de bloqueo en PostgreSQL** y **Transacciones largas de PostgreSQL** nombran las sesiones que les estorban, así que arregla eso primero. Cuando las consultas de un proceso esperan hasta fallar, su hallazgo **PostgreSQL** dice que el pool está lleno mientras PostgreSQL responde, y esta solución también vale para él.

:::tabs
@tab Docker Compose
Mira qué contenedores retienen conexiones, en qué estado, y las consultas que llevan más tiempo en ejecución:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Si OneUptime necesita más conexiones, define `DATABASE_MAX_OPEN_CONNECTIONS` en `config.env` por encima de 50, su valor predeterminado, de modo que el pool de cada contenedor quepa en el `max_connections` de PostgreSQL (`POSTGRES_MAX_CONNECTIONS`). Luego ejecuta `npm start`.
@tab Kubernetes
Mira qué pods retienen conexiones, en qué estado, y las consultas que llevan más tiempo en ejecución:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Si OneUptime necesita más conexiones, aumenta `deployment.databaseMaxOpenConnections` en tus valores de Helm, o el `databaseMaxOpenConnections` propio de un componente, de modo que el pool de cada pod quepa en el `max_connections` de PostgreSQL. Luego ejecuta `helm upgrade`.
:::

### Esperas de bloqueo en PostgreSQL

Hay consultas que esperan bloqueos que tienen otras consultas. Las solicitudes y los trabajos en segundo plano que necesitan las mismas filas esperan con ellas. La causa habitual es una transacción larga, o una consulta que quedó en ejecución tras detenerse el proceso que la lanzó.

La página **PostgreSQL** de Estado de OneUptime las lista en **Esperas de bloqueo**, en todas las ediciones: cada consulta que espera, la consulta que tiene su bloqueo y las sentencias que terminan esta última. Ejecútalas con `psql`, como se muestra abajo: la primera cancela la consulta, y la segunda cierra su conexión, lo que también termina una transacción que haya quedado abierta.

:::tabs
@tab Docker Compose
Lista cada consulta en espera, la consulta que la bloquea y cuánto tiempo lleva esperando:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Termina la consulta que bloquea con su `blocking_pid`, primero de forma suave:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Lista cada consulta en espera, la consulta que la bloquea y cuánto tiempo lleva esperando:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Termina la consulta que bloquea con su `blocking_pid`, primero de forma suave:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### Transacciones largas de PostgreSQL

Una transacción lleva abierta más de una hora, así que el vacuum no puede eliminar las filas que todavía podría ver: las tablas y sus índices crecen, y las consultas se ralentizan. Las sesiones propias de OneUptime no pueden mantener una abierta tanto tiempo. Otro cliente de su base de datos sí: un `psql` que se dejó abierto después de `BEGIN`, un `pg_dump` largo, una herramienta de informes, una transacción preparada que nadie confirmó o un slot de replicación cuyo standby o consumidor se quedó atrás. El hallazgo nombra cuál: la sesión, con su ID de proceso; la transacción preparada, con su gid; o el slot de replicación. Pasadas 6 horas, o en cuanto retrasa el vacuum en más de 100 millones de ID de transacción, es algo que arreglar. Deja que termine una copia de seguridad o una restauración salvo que esté atascada, y nunca termines una sesión que ejecuta una migración de OneUptime: una migración terminada a medias vuelve a empezar en el siguiente arranque.

:::tabs
@tab Docker Compose
Lista las transacciones que llevan más tiempo abiertas y las transacciones preparadas:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Termina la sesión que nombra el hallazgo con su ID de proceso, lo que revierte su transacción. Confirma o revierte una transacción preparada con su gid, como lo haría la aplicación que la preparó:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Elimina un slot de replicación cuyo standby o consumidor ya no existe como muestra [Slot de replicación de PostgreSQL](#slot-de-replicación-de-postgresql).
@tab Kubernetes
Lista las transacciones que llevan más tiempo abiertas y las transacciones preparadas:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Termina la sesión que nombra el hallazgo con su ID de proceso, lo que revierte su transacción. Confirma o revierte una transacción preparada con su gid, como lo haría la aplicación que la preparó:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Elimina un slot de replicación cuyo standby o consumidor ya no existe como muestra [Slot de replicación de PostgreSQL](#slot-de-replicación-de-postgresql).
:::

### Tablas hinchadas de PostgreSQL

Una tabla contiene más de un millón de filas muertas, más de una quinta parte de sus filas vivas, y el vacuum no la ha limpiado en un día. Las filas muertas son lo que dejan las actualizaciones y las eliminaciones hasta que el vacuum las elimina: hasta entonces, la tabla y sus índices crecen, y las consultas que la leen se ralentizan. Cuando algo retrasa el vacuum, el hallazgo lo nombra: termina eso primero, como muestra [Transacciones largas de PostgreSQL](#transacciones-largas-de-postgresql), ya que el vacuum no puede eliminar una fila que todavía está retenida.

:::tabs
@tab Docker Compose
Mira las tablas con más filas muertas, cuándo se les pasó el vacuum por última vez y si el autovacuum está activado:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Pásale el vacuum a la tabla que nombra el hallazgo:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Si vuelve a ocurrir, comprueba que el autovacuum está activado, para PostgreSQL y para esa tabla.
@tab Kubernetes
Mira las tablas con más filas muertas, cuándo se les pasó el vacuum por última vez y si el autovacuum está activado:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Pásale el vacuum a la tabla que nombra el hallazgo:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Si vuelve a ocurrir, comprueba que el autovacuum está activado, para PostgreSQL y para esa tabla.
:::

### Edad de ID de transacción de PostgreSQL

PostgreSQL numera las transacciones y debe congelar las filas antiguas antes de que se agoten los números. Cuando autovacuum no da abasto, el ID de transacción más antiguo crece hacia el límite, en el que PostgreSQL deja de aceptar escrituras para proteger los datos. Las causas habituales: autovacuum está desactivado o es demasiado lento, o una transacción que lleva mucho tiempo abierta le impide congelar filas.

:::tabs
@tab Docker Compose
Mira la edad de cada base de datos, las tablas más antiguas y las transacciones que siguen abiertas:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Termina una transacción que lleva horas abierta con `pg_terminate_backend(<pid>)` y congela las tablas más antiguas:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Mira la edad de cada base de datos, las tablas más antiguas y las transacciones que siguen abiertas:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Termina una transacción que lleva horas abierta con `pg_terminate_backend(<pid>)` y congela las tablas más antiguas:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### Disco de PostgreSQL

El volumen de PostgreSQL se está llenando, o PostgreSQL rechazó una escritura porque su disco está lleno. Cada incidente, alerta, cambio de estado de un monitor y evento de guardia se guarda en PostgreSQL. Cuando su disco está lleno, rechaza todas las escrituras, y se detiene en cuanto no puede escribir su WAL: OneUptime se detiene con él. OneUptime compara todas las bases de datos y el WAL con el tamaño del volumen: merece un vistazo a partir del 80 % usado, y es algo que arreglar a partir del 90 %. **Salud > Capacidad** también envía un correo a los administradores maestros. Una escritura rechazada se notifica durante los 10 minutos siguientes a la última, en cualquier instalación. Cuando un slot de replicación que nada usa mantiene WAL en el volumen, el hallazgo lo nombra: consulta [Slot de replicación de PostgreSQL](#slot-de-replicación-de-postgresql).

:::tabs
@tab Docker Compose
El PostgreSQL incluido guarda sus datos en el volumen `postgres`, en el propio disco del servidor, que ya vigila el hallazgo **Disco de ClickHouse**. Mira cuánto está de lleno el disco y qué ocupa el espacio:

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Libera espacio en el disco del servidor, o amplíalo. Cuando PostgreSQL tiene un disco propio, define `POSTGRES_VOLUME_SIZE_BYTES` en `config.env` con su tamaño (`500G`, `500Gi` o bytes) y ejecuta `npm start`, para que OneUptime pueda decir cuánto está de lleno. Vuelve a definirlo cuando amplíes el disco.
@tab Kubernetes
El chart le indica a OneUptime el tamaño del volumen de PostgreSQL: `postgresql.primary.persistence.size` (25Gi de forma predeterminada), o `postgresOperator.cnpg.persistence.size` con CloudNativePG. Para un PostgreSQL propio, define `externalPostgres.volumeSize` con el tamaño de su disco. Mira cuánto está de lleno el volumen y si su StorageClass puede ampliarlo:

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

Aumenta el tamaño en tus valores de Helm y ejecuta `helm upgrade`: el volumen se amplía in situ cuando su StorageClass permite ampliar volúmenes. Amplía el disco de tu propio PostgreSQL allí donde se ejecuta, y luego define `externalPostgres.volumeSize` con su nuevo tamaño.
:::

### Slot de replicación de PostgreSQL

Un slot de replicación conserva cada segmento de WAL que su standby o consumidor todavía no ha recibido. Cuando ya nada usa el slot, como un standby que se retiró o una herramienta de copias de seguridad o de captura de cambios que se detuvo, los conserva para siempre, y el disco de PostgreSQL se llena. El hallazgo nombra un slot que nada usa y que conserva más de 1 GB de WAL, y lo considera algo que arreglar a partir de 10 GB o de una quinta parte del volumen. Elimínalo solo cuando ya nada lo necesite. Si un standby o una herramienta todavía lo necesita, vuelve a ponerlo en marcha para que se ponga al día.

:::tabs
@tab Docker Compose
Lista los slots, si algo usa cada uno y el WAL que conserva cada uno:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Elimina el slot que nombra el hallazgo:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Lista los slots, si algo usa cada uno y el WAL que conserva cada uno:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Elimina el slot que nombra el hallazgo:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Con tu propio PostgreSQL, ejecuta las mismas sentencias con tu propio cliente.
:::

### Réplica de lectura de PostgreSQL

OneUptime envía las consultas de solo lectura a una réplica de lectura, y la réplica no responde, así que van al primario en su lugar. No se pierde nada, pero el primario hace todo el trabajo.

:::tabs
@tab Docker Compose
`DATABASE_READ_REPLICA_HOST` y `DATABASE_READ_REPLICA_PORT`, en `config.env`, indican la réplica. Mira qué valores tienen y por qué la aplicación no pudo llegar a ella:

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs --services=app | grep -i replica
```

Inicia la réplica o corrige su dirección, y luego ejecuta `npm start`. Para dejar de usarla, vacía `DATABASE_READ_REPLICA_HOST` y ejecuta `npm start`.
@tab Kubernetes
Con CloudNativePG, el chart dirige OneUptime a su Service de solo lectura cuando `postgresOperator.cnpg.instances` es mayor que 1. Con tu propio PostgreSQL, `externalPostgres.readReplica.host` y `externalPostgres.readReplica.port` indican la réplica. Comprueba si las réplicas se están ejecutando:

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

Inicia la réplica o corrige su dirección, y luego ejecuta `helm upgrade`. Para dejar de usarla, define `postgresOperator.cnpg.readReplica.enabled: false` o vacía `externalPostgres.readReplica.host`.
:::

### Configuración de sesión de PostgreSQL

OneUptime pide a PostgreSQL `lock_timeout` y `jit=off` al conectarse. Un pooler de conexiones delante de PostgreSQL, como tu propio PgBouncer, los descartó, así que una consulta puede esperar un bloqueo indefinidamente.

:::tabs
@tab Docker Compose
Conéctate a través de tu pooler con tu propio cliente y ejecuta `SHOW lock_timeout; SHOW jit;` para ver lo que recibe una sesión. Defínelos en la base de datos, para que todas las sesiones los tengan, descarte lo que descarte el pooler:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

O añade `options` a `ignore_startup_parameters` en la configuración de tu PgBouncer.
@tab Kubernetes
El PgBouncer del propio chart ya los transmite (`pgbouncer.ignoreStartupParameters`), y su PostgreSQL ya trae `lock_timeout`. Con tu propio pooler o tu propio PostgreSQL, defínelos en la base de datos:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Con un PostgreSQL externo, ejecuta las mismas sentencias con tu propio cliente.
:::

### Certificado TLS de PostgreSQL

OneUptime se conecta a PostgreSQL por TLS sin comprobar el certificado de PostgreSQL. La conexión está cifrada, pero quien pueda interponerse entre ambos puede hacerse pasar por la base de datos y leer lo que OneUptime le envía. Cuando comprueba el certificado, OneUptime solo se conecta si la CA que indiques, o una CA pública si no indicas ninguna, lo firmó para el host al que se conecta.

:::tabs
@tab Docker Compose
Mira lo que pide `config.env`:

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

Define `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, pon en `DATABASE_SSL_CA` la CA que firmó el certificado de PostgreSQL, salvo que lo firmara una CA pública, y ejecuta `npm start`. Cuando el certificado no pasa la comprobación, OneUptime no se conecta, y el registro de la aplicación dice por qué:

```bash
npm run logs --services=app | grep "TLS verification of PostgreSQL"
```
@tab Kubernetes
Mira lo que recibe la aplicación de tus valores:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

Define `externalPostgres.ssl.verify: true`, con la CA que firmó el certificado de PostgreSQL en `externalPostgres.ssl.ca`, salvo que lo firmara una CA pública, y ejecuta `helm upgrade`. Cuando el certificado no pasa la comprobación, OneUptime no se conecta, y la aplicación y el Job de migración registran por qué:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS verification of PostgreSQL"
```
:::

## Salud de Valkey

### Política de expulsión de Valkey

Valkey descarta claves para hacer sitio cuando su `maxmemory-policy` no es `noeviction`. Las colas de los trabajos en segundo plano y sus bloqueos viven en Valkey, así que puede descartar un trabajo o un bloqueo sin avisar.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

El Valkey propio de OneUptime arranca con `noeviction`. Con el tuyo, define `maxmemory-policy noeviction` en su configuración.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

El Valkey del chart arranca con `noeviction`: mantenlo si defines `valkey.commonConfiguration`. Con tu propio Valkey o con uno gestionado, define allí `maxmemory-policy noeviction`.
:::

### Memoria de Valkey

Valkey is close to its `maxmemory`, or has none. Once full it refuses writes: background jobs cannot be queued, and telemetry is refused.

OneUptime Health judges it by one rule in its findings, on **Health > Capacity** and in its emails, and in the outage notifications. From 70% of `maxmemory` it is worth a look: Capacity says it is near its limit and emails the master admins. From 85% it is something to fix: OneUptime refuses telemetry there (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`, which is something to fix from its own line when you set it lower), the Capacity email is marked critical, and an outage notification goes out. The notification says it is over once Valkey is back under 70%. A Valkey with no `maxmemory` is worth a look too: it grows until its server runs out of memory, and is then killed.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

Aumenta `VALKEY_MAX_MEMORY` en `config.env` (`2gb` si está vacío) y luego ejecuta `npm start`. Si las colas siguen creciendo, los workers van con retraso: consulta [Cuando ningún servidor procesa las colas](/docs/self-hosted/architecture#cuando-ningún-servidor-procesa-las-colas).
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

Aumenta `valkey.master.resources.limits.memory` (el `maxmemory` de Valkey es una parte de ese valor) o define `valkey.maxmemory`. Para separar las colas de la caché, define `valkey.queue.enabled: true`. Luego ejecuta `helm upgrade`.
:::

### Expulsiones de claves en Valkey

Valkey ha descartado claves para hacer sitio, y con ellas trabajos en segundo plano, contadores de límites de frecuencia o bloqueos. Ocurre cuando la política de expulsión no es `noeviction` y la memoria está llena. Corrige ambas cosas, como en [Política de expulsión de Valkey](#política-de-expulsión-de-valkey) y [Memoria de Valkey](#memoria-de-valkey).

Valkey counts the keys it evicted from the moment it started. OneUptime Health tells you how many it evicted in the last 30 minutes, with the count since it started: it keeps a reading of Valkey's counters in Valkey every few minutes, and compares them. Half an hour after the last eviction the finding goes away, and so does the outage notification, with no restart of Valkey. Without an earlier reading, a count on a Valkey that started less than an hour ago counts as recent; one on a Valkey that has run longer is not said, as OneUptime cannot tell when it happened.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep evicted_keys
```
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep evicted_keys
```
:::

### Conexiones rechazadas en Valkey

Valkey rechazó conexiones porque llegó a `maxclients`. Cuenta cada conexión de la aplicación, de los workers y de las sondas.

As with evicted keys, OneUptime Health tells you how many it refused in the last 30 minutes, and the finding goes away half an hour after the last one. From 100 in that time it is something to fix.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

Ejecuta menos contenedores `app` y `worker`, o aumenta `maxclients` en la configuración de tu propio Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

Reduce el máximo de réplicas al que escalan la aplicación, el worker y el escritor de telemetría, o aumenta `maxclients` con `valkey.commonConfiguration`, y luego ejecuta `helm upgrade`.
:::

### Persistencia de Valkey

Valkey no pudo escribir en su disco. Hasta que pueda, puede rechazar todas las escrituras con un error `MISCONF`. Las causas habituales: un disco lleno, un volumen en el que no puede escribir o un host que no le deja hacer fork.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs --services=valkey
df -h
```

Libera espacio en el servidor. Si el registro dice que el fork falló, define `vm.overcommit_memory = 1` en el host con `sysctl`. Luego ejecuta `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

Un volumen lleno: aumenta `valkey.master.persistence.size` y luego ejecuta `helm upgrade`.
:::

### Valkey restarted

The Valkey that holds OneUptime's queues restarted in the last day: its container or pod was restarted, killed for its memory or moved to another node, or its server rebooted. By default Valkey keeps nothing on disk, so it comes back empty, and every job that waited in it is lost: notifications not yet sent, such as the emails, SMS and calls for an incident just opened, workflow runs, retries waiting their turn, and monitor results and telemetry not yet processed. Scheduled jobs are not lost: each OneUptime server adds them again when Valkey is back.

The finding says when Valkey restarted, for a day after. When Valkey keeps an append-only file, it says the queued jobs were kept. When Valkey loses what it held while OneUptime runs, OneUptime also records which queues held jobs and how many, and the telemetry lost finding and the Downtime and lost telemetry card name them.

Keeping the jobs has a cost: Valkey writes every change to disk, in an append-only file synced every second, which takes disk space and adds a little latency on a slow disk. On Kubernetes its memory limit is also set lower, to leave room for rewriting the file.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs --services=valkey
```

To keep the queued jobs across a restart, set `VALKEY_APPEND_ONLY=yes` in `config.env`, then run `npm start`. Valkey restarts once to turn it on, and that restart does not keep what it held.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

To keep the queued jobs across a restart, run the queues on a Valkey of their own kept on disk (`valkey.queue.enabled: true`), or set `valkey.master.persistence.enabled: true`, on a fast disk, then run `helm upgrade`. Kubernetes does not let an upgrade add a volume to the Valkey StatefulSet, so before that delete the StatefulSet and leave its pod running: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## Salud de ClickHouse

### Contrapresión de inserción en ClickHouse

ClickHouse está rechazando inserciones, así que OneUptime retiene la telemetría y sus workers esperan. Las causas habituales: su disco está casi lleno, las fusiones van con retraso ([Partes activas de ClickHouse](#partes-activas-de-clickhouse)) o se ejecutan demasiadas inserciones a la vez.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs --services=clickhouse
```

Libera espacio en disco, luego reduce `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` en `config.env` para que se ejecuten menos inserciones a la vez, y ejecuta `npm start`.
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Aumenta `clickhouse.persistence.size` cuando el disco esté casi lleno, y reduce `app.telemetryFanInMaxConcurrentInserts` (y `worker.telemetryFanInMaxConcurrentInserts` con `worker.enabled`) para que se ejecuten menos inserciones a la vez. Luego ejecuta `helm upgrade`.
:::

En la página **ClickHouse** de Estado de OneUptime, **Capacidad de ClickHouse** muestra los discos y lo que guarda cada tabla, y **Mutaciones y fusiones** muestra las fusiones en curso y los ajustes que limitan las inserciones y las fusiones.

### Mutaciones de ClickHouse

ClickHouse no pudo ejecutar mutaciones: las sentencias `ALTER TABLE ... DELETE` y `UPDATE` que usan la retención y la depuración. Una mutación fallida se reintenta y bloquea las mutaciones que la siguen en su tabla.

La página **ClickHouse** de Estado de OneUptime las lista en **Mutaciones y fusiones**, en todas las ediciones: cada mutación que ClickHouse no ha terminado, por qué falló cada una y la sentencia que la cancela. Corrige lo que la hizo fallar, a menudo un disco lleno. Para cancelar una que no puede completarse, ejecuta su sentencia con `clickhouse-client`, como se muestra abajo.

:::tabs
@tab Docker Compose
Lista las mutaciones fallidas, con el motivo de cada fallo:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Corrige lo que indica `latest_fail_reason`, a menudo un disco lleno. Para detener una mutación que no puede completarse, pon entre las comillas la sentencia que muestra la página:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Lista las mutaciones fallidas, con el motivo de cada fallo:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Corrige lo que indica `latest_fail_reason`, a menudo un disco lleno. Para detener una mutación que no puede completarse, pon entre las comillas la sentencia que muestra la página:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### Partes activas de ClickHouse

Cada inserción escribe una parte, y ClickHouse fusiona las partes en segundo plano. Una partición con demasiadas partes activas significa que las fusiones van con retraso; a partir de 300, ClickHouse rechaza las inserciones en ella. Las causas habituales: muchas inserciones pequeñas, o un ClickHouse al que le falta CPU o velocidad de disco para sus fusiones.

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime ya agrupa en lotes las inserciones de telemetría. Haz los lotes más grandes y menos numerosos: aumenta `TELEMETRY_FANIN_MAX_WAIT_MS` y reduce `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` en `config.env`, y luego ejecuta `npm start`. Da más CPU al servidor si las fusiones siguen yendo con retraso.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime ya agrupa en lotes las inserciones de telemetría. Haz los lotes más grandes y menos numerosos: aumenta `app.telemetryFanInMaxWaitMs` y reduce `app.telemetryFanInMaxConcurrentInserts` (lo mismo bajo `worker` con `worker.enabled`). Da más CPU a ClickHouse con `clickhouse.resources`. Luego ejecuta `helm upgrade`.
:::

### Disco de ClickHouse

El disco de ClickHouse se está llenando. Cuando esté lleno, ClickHouse dejará de guardar telemetría.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

Da más espacio al disco del servidor o haz que OneUptime guarde menos: activa la depuración automática en **Política de capacidad de ClickHouse**, en la página **ClickHouse** de Estado de OneUptime, y acorta la retención de los proyectos que más envían.
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

Aumenta `clickhouse.persistence.size` y ejecuta `helm upgrade`: el chart amplía el volumen sin moverlo cuando su clase de almacenamiento lo permite. O activa la depuración automática en **Política de capacidad de ClickHouse**, en la página **ClickHouse** de Estado de OneUptime.
:::

Un disco que, según la previsión, se llenará pronto se corrige igual: [Cuando se llena](/docs/self-hosted/clickhouse-disk#cuándo-se-llena) explica cómo lo prevé OneUptime.

### Esquema de ClickHouse

Cada actualización sincroniza las tablas de ClickHouse con los modelos de la versión. La sincronización solo añade: una columna cuyo tipo difiere del modelo se queda como está, y una vista materializada que no puede crear se omite, así que la telemetría que llena esa vista deja de llenarse. La página **Migraciones** de Estado de OneUptime lista lo que la última sincronización no pudo hacer. Una migración de datos de la versión aún puede cambiarlo. Cuando no quede ninguna, abre un issue en el GitHub de OneUptime con lo que lista esa página: cambiar una columna, o reconstruir una vista, es tarea de una migración de datos.

:::tabs
@tab Docker Compose
OneUptime sincroniza el esquema al arrancar. Lee lo que registró la sincronización y el tipo de la columna en ClickHouse:

```bash
npm run logs --services=app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
El Job de migración del chart sincroniza el esquema, una vez por cada `helm upgrade`. Lee lo que registró la sincronización y el tipo de la columna en ClickHouse:

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Con `migrate.enabled: false`, los pods de la aplicación lo sincronizan al arrancar: lee `kubectl logs deploy/my-oneuptime-app --tail=2000` en su lugar.
:::

### Entradas del registro de auditoría no guardadas

Un worker guarda cada entrada del registro de auditoría en ClickHouse, y vuelve a intentarlo durante aproximadamente un día cuando ClickHouse la rechaza. El hallazgo dice cuántas entradas, como mínimo, siguen sin guardarse: la cola del registro de auditoría conserva los trabajos que las contienen, los últimos 10.000 trabajos, hasta que un administrador maestro los reintenta o los descarta, y las entradas no se guardan en ningún otro sitio. Primero averigua por qué ClickHouse rechaza las inserciones, por ejemplo por un disco sin espacio: consulta [Cuando ClickHouse rechaza la telemetría](/docs/self-hosted/clickhouse-disk#cuando-clickhouse-rechaza-la-telemetría). Cuando las acepte, elige **Reintentar** bajo este hallazgo en la primera página de **Estado de OneUptime**, en el Admin Dashboard. **Descartar** las elimina para siempre. Consulta [Cuando no se pudieron guardar entradas del registro de auditoría](/docs/self-hosted/architecture#cuando-las-entradas-del-registro-de-auditoría-no-se-pudieron-guardar).

:::tabs
@tab Docker Compose
`npm run doctor` dice cuántas entradas no se han guardado, hasta que se guarden o se descarten:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` dice cuántas entradas no se han guardado, hasta que se guarden o se descarten:

```bash
helm test my-oneuptime --logs
```
:::

## Telemetría y relojes

### Telemetría rechazada

OneUptime rechaza la telemetría que no puede procesar a tiempo y pide a los emisores que vuelvan a intentarlo más tarde. Rechaza la telemetría de todos los proyectos mientras su Valkey de colas usa más del `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` de su memoria, y un tipo de telemetría de un proyecto mientras esperan más de `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT` lotes de ese tipo. Los monitores siguen comprobando en ambos casos.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs --services=app
```

Para todos los proyectos: da más memoria a Valkey con `VALKEY_MAX_MEMORY` en `config.env` y luego averigua por qué la cola acumula tanto: workers que van con retraso, o ClickHouse rechazando lo que guardan. Para un proyecto: define sus presupuestos en su página **Presupuestos de ingesta** o aumenta `TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT` en `config.env`. Luego ejecuta `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

Para todos los proyectos: aumenta `valkey.master.resources.limits.memory` (`valkey.queue.master.resources.limits.memory` para un Valkey de colas propio) y luego averigua por qué la cola acumula tanto: workers que van con retraso, o ClickHouse rechazando lo que guardan. Para un proyecto: define sus presupuestos en su página **Presupuestos de ingesta** o aumenta `telemetry.projectQueueLimit`. Luego ejecuta `helm upgrade`.
:::

### Los relojes no coinciden

El reloj de la aplicación de OneUptime y el reloj de un almacén de datos no coinciden. OneUptime compara las horas que escriben ambos, así que los monitores y las sondas pueden parecer retrasados o desconectados, y a los gráficos les pueden faltar datos. Activa la sincronización horaria, con chrony o systemd-timesyncd, allí donde un reloj vaya desfasado.

:::tabs
@tab Docker Compose
Los contenedores usan el reloj del host. Compruébalo en el servidor, y en el host del almacén de datos si se ejecuta en otro sitio:

```bash
timedatectl status
```

`System clock synchronized: no`: activa la sincronización horaria, por ejemplo con `sudo timedatectl set-ntp true`.
@tab Kubernetes
Los pods usan el reloj de su nodo. Compara el de la aplicación y el de cada almacén de datos con el tuyo:

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- date -u
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

Activa la sincronización horaria en cada nodo cuyo reloj vaya desfasado, y en el host del almacén de datos si se ejecuta fuera del clúster.
:::

## Sondas

### Agrupamiento de sondas

Una sonda ejecuta muchos workers de monitorización que obtienen pocos monitores cada vez, así que pide trabajo a PostgreSQL con mucha más frecuencia de la necesaria. Menos workers que obtengan más monitores cada uno comprueban los mismos con menos consultas.

:::tabs
@tab Docker Compose
`config.env` configura las dos sondas que ejecuta OneUptime: aumenta `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT` (por ejemplo, a `50`) y reduce `GLOBAL_PROBE_1_MONITORING_WORKERS`, y lo mismo para `GLOBAL_PROBE_2_`. Luego ejecuta `npm start`. Una sonda que ejecutas tú mismo usa `PROBE_MONITOR_FETCH_LIMIT` y `PROBE_MONITORING_WORKERS`.
@tab Kubernetes
Aumenta `probes.<name>.monitorFetchLimit` (por ejemplo, a `50`) y reduce `probes.<name>.monitoringWorkers` en tus valores de Helm, y luego ejecuta `helm upgrade`. Una sonda que ejecutas tú mismo usa `PROBE_MONITOR_FETCH_LIMIT` y `PROBE_MONITORING_WORKERS`.
:::

### Pings ICMP de la sonda

La sonda no puede enviar pings ICMP nativos, así que los monitores de ping recurren a una alternativa o fallan. Una sonda necesita la capacidad `NET_RAW` o un `net.ipv4.ping_group_range` que incluya su usuario.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
```

Las sondas `probe-1` y `probe-2` de OneUptime reciben `NET_RAW`. Una sonda que ejecutas tú mismo: añade `--cap-add NET_RAW` a su `docker run`, o `cap_add: [NET_RAW]` a su servicio de Compose.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

El chart da `NET_RAW` a sus sondas. Un nivel de admisión de Pod Security o una política que lo elimine impide que funcionen los pings: permítelo para los pods de la sonda, o define el sysctl `net.ipv4.ping_group_range` como `0 2147483647` en el contexto de seguridad de sus pods.
:::

### Navegador sintético de la sonda

La sonda no puede ejecutar de forma fiable las comprobaciones sintéticas de navegador: falta Chromium o `/dev/shm` es demasiado pequeño para él.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
sh Scripts/Install/WithConfig.sh docker compose exec probe-1 df -h /dev/shm
```

La imagen de sonda de OneUptime incluye Chromium. Da a la sonda al menos 512 MiB de memoria compartida: `GLOBAL_PROBE_1_SHM_SIZE` (o `GLOBAL_PROBE_2_SHM_SIZE`) en `config.env`, `512m` si está vacío. Luego ejecuta `npm start`.
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-probe-one -- df -h /dev/shm
```

El chart monta un `/dev/shm` en memoria del tamaño de `probes.<name>.syntheticMonitorSharedMemorySizeLimit`, `512Mi` si está vacío: auméntalo si las comprobaciones se quedan sin memoria compartida y luego ejecuta `helm upgrade`. Usa la imagen de sonda que distribuye OneUptime, que incluye Chromium.
:::

### Estado de réplicas de la sonda

Algunas copias de una sonda tienen problemas, así que sus monitores se comprueban tarde o no se comprueban. Cada tipo de problema es un hallazgo propio: nombra las copias por su hostname, y el ajuste que corresponde a ese tipo. En **Réplicas de sondas**, en la página **Sondas globales** de Estado de OneUptime, cada copia de cada sonda conectada aparece con su hostname, su versión, cuándo informó por última vez y qué le pasa.

- **Resultados descartados**: la sonda no pudo entregar resultados de comprobaciones a OneUptime. OneUptime se estaba reiniciando o estaba fuera de su alcance, o respondió que estaba ocupado porque su cola estaba llena, y el registro de la sonda dice cuál de estas cosas pasó. Ningún ajuste de la sonda los recupera: corrige eso y luego reinicia la sonda, ya que el recuento corre desde que arrancó.
- **Comprobaciones sintéticas en espera**: tiene más comprobaciones sintéticas de las que ejecuta a la vez. Deja que ejecute más y dale la memoria que necesitan: hasta 1,5 GiB cada una.
- **Sondeos de dispositivos en espera**: sondea a la vez tantos dispositivos de red como tiene permitido. Deja que sondee más y dale la CPU correspondiente.
- **Falta de CPU**: se bloquea, así que sus comprobaciones pueden agotar el tiempo de espera y sus monitores parecer caídos. Dale más CPU.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
docker stats --no-stream
```

Define estos ajustes en `config.env` para `probe-1`, o los mismos con `GLOBAL_PROBE_2_` para `probe-2`, y luego ejecuta `npm start`:

- Comprobaciones sintéticas en espera: aumenta `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`. Una vez definido, `npm start` no pone ningún límite de memoria a la sonda, así que el servidor necesita esa memoria.
- Sondeos de dispositivos en espera: aumenta `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`.
- Falta de CPU: las sondas no tienen ningún ajuste de CPU. Da más CPU al servidor o reduce `GLOBAL_PROBE_1_MONITORING_WORKERS`.
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Define estos ajustes en tus valores de Helm y luego ejecuta `helm upgrade`:

- Comprobaciones sintéticas en espera: aumenta `probes.<name>.syntheticMonitorMaxConcurrency`, y `probes.<name>.resources.limits.memory` en proporción, unos 1,5 GiB por cada una. La sonda ejecuta a la vez tantas como quepan en su límite de memoria, hasta 4: mientras el límite la restrinja a menos, auméntalo.
- Sondeos de dispositivos en espera: aumenta `probes.<name>.networkDevicePollConcurrency`.
- Falta de CPU: aumenta `probes.<name>.resources.requests.cpu`, y con él su límite de CPU si tiene uno.
:::

Una sonda que ejecutas tú mismo usa `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` y `PROBE_MONITORING_WORKERS`.

### Reloj de la sonda

El reloj de una sonda global estaba desfasado más de 30 segundos respecto al de OneUptime cuando se registró, en la cantidad que indica el hallazgo. Los códigos de un solo uso que genera para los monitores que inician sesión con ellos pueden fallar, y las horas que marca en sus comprobaciones van desfasadas lo mismo. A partir de cinco minutos es un hallazgo que hay que corregir. Activa la sincronización horaria, con chrony o systemd-timesyncd, donde se ejecuta la sonda.

:::tabs
@tab Docker Compose
Las sondas `probe-1` y `probe-2` de OneUptime usan el reloj del servidor. Compruébalo:

```bash
timedatectl status
```

`System clock synchronized: no`: activa la sincronización horaria, por ejemplo con `sudo timedatectl set-ntp true`.
@tab Kubernetes
Los pods de una sonda usan el reloj de su nodo. Compara el de la sonda con el de la aplicación:

```bash
kubectl exec deploy/my-oneuptime-probe-one -- date -u
kubectl exec deploy/my-oneuptime-app -- date -u
```

Activa la sincronización horaria en el nodo cuyo reloj va desfasado.
:::

### Acceso a internet de la sonda

Una sonda global llegaba a internet y luego perdió el acceso. Al arrancar, y cada diez minutos, consulta sitios conocidos por HTTPS, a través de su propia configuración de proxy, y desde la hora que indica el hallazgo no ha llegado a ninguno. Hasta que vuelva a llegar a ellos, retiene los resultados de sus comprobaciones fallidas de direcciones públicas, para que sus monitores conserven su estado en lugar de abrir cada uno un incidente, y sigue informando de sus comprobaciones de direcciones privadas. Una ejecución de **Probar monitor** nunca se retiene. Restablece la salida a internet de la sonda: sus reglas de firewall, su proxy (`HTTP_PROXY`, `HTTPS_PROXY`), su resolvedor DNS y su puerta de enlace NAT. Una sonda que no ha llegado a esos sitios desde que arrancó se considera aislada (air-gapped) e informa de sus comprobaciones fallidas como antes. Una sonda que ejecutas tú mismo las informa todas con `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false`.

El registro de la sonda dice cuándo perdió el acceso, por qué y cuándo volvió a llegar a internet:

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1 | grep -i internet
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=500 | grep -i internet
```
:::

### Concordancia entre sondas

Una sonda global falló la mayoría de sus comprobaciones de monitores que otras sondas vieron activos en los últimos 10 minutos, así que es más probable que el fallo esté en el camino de esta sonda a esos monitores que en los propios monitores. Solo cuentan los monitores que comprueban dos o más sondas. Compara a qué puede llegar esta sonda con a qué pueden llegar las demás: sus reglas de firewall, su proxy, su resolvedor DNS y sus rutas hacia las direcciones de esos monitores. Su registro dice por qué falló cada comprobación:

:::tabs
@tab Docker Compose
```bash
npm run logs --services=probe-1
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```
:::

### A global probe stopped reporting

A global probe has not reported since the time the finding names, while another global probe still reports. Its monitors are checked by their other probes only, and a monitor no other probe checks is not checked at all: the finding says how many of each. The usual causes: its container or pod stopped or keeps restarting, it cannot reach OneUptime's address, or the server no longer knows its key. If you no longer run it, move its monitors to another global probe with **Move Monitors** under **Settings > Global Probes**, then delete it there.

:::tabs
@tab Docker Compose
See whether it runs, and read why it stopped:

```bash
npm run ps
npm run logs --services=probe-1
```

Then run `npm start` to start it again. For the second probe, use `probe-2`.
@tab Kubernetes
See whether it runs, and read why it stopped:

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Then start it again with `kubectl rollout restart deploy/my-oneuptime-probe-one`. Each probe of the Helm values' `probes` runs as `my-oneuptime-probe-<key>`.
:::

## Dirección y certificados

**Network & domains**, under **OneUptime Health** in the Admin Dashboard, shows on one page what this section checks, with the fix of each thing that fails: your address opened the way visitors open it (its name, the host name and HTTPS it reaches OneUptime with, WebSockets, requests of 50 MB, OTLP over gRPC, HSTS and the certificate people get), how OneUptime tells visitors' addresses apart, every project's custom domains and why their certificates fail to renew, and each service outside the server that its settings use, reached directly or through your outbound proxy. It asks only the hosts your settings name. Opening the page shows what the checks last found, and runs them when none ran in the last day; **Run again** runs them now. **Copy for support** copies all of it, and the Support Bundle carries the same in `networkAndDomains`.

### Dirección de visitante compartida

Varias personas iniciaron sesión desde una misma dirección de red privada. OneUptime cuenta a cada visitante por su dirección, así que las cuenta como una sola: los inicios de sesión fallidos de una persona pueden bloquear a las demás. Normalmente, algo delante de OneUptime le hace llegar a todos los visitantes desde una dirección propia. No hay que cambiar nada si estas personas comparten un ordenador o una VPN.

Un proxy propio puede transmitir la dirección de cada visitante, pero OneUptime solo puede fiarse de ella mientras el proxy sea la única vía de entrada: cualquiera que llegue a OneUptime rodeando el proxy elige la dirección que ve OneUptime. Así que primero haz que el proxy sea la única vía de entrada y luego cuéntalo.

:::tabs
@tab Docker Compose
Sin un proxy propio, es Docker: hace llegar a OneUptime a todos los que entran por IPv6 desde una misma dirección. Activa IPv6 en la red de OneUptime, como muestra [Direcciones de los visitantes](/docs/installation/docker-compose#direcciones-de-los-visitantes).

Detrás de un proxy propio en este servidor, publica los puertos de OneUptime solo en la dirección de loopback, para que los visitantes lleguen a él únicamente a través del proxy. Luego cuenta el proxy:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2` counts your proxy and OneUptime's ingress: add one for each further proxy that appends to `X-Forwarded-For`, such as a CDN. Then run `npm start`. With the proxy on another machine, let only the proxy reach ports 80 and 443, with your firewall. [Use your own reverse proxy](/docs/installation/docker-compose#usar-tu-propio-proxy-inverso) has each step. A load balancer that ends each connection itself, such as DigitalOcean's or Hetzner's, adds no `X-Forwarded-For`: have it send the PROXY protocol, and set `INGRESS_PROXY_PROTOCOL=true` with its addresses in `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`, as [Behind a load balancer that sends the PROXY protocol](/docs/installation/docker-compose#detrás-de-un-balanceador-de-carga-que-envía-el-protocolo-proxy) shows.
@tab Kubernetes
Con el Service del gateway del chart como `LoadBalancer` o `NodePort`, conserva la dirección de cada visitante en el camino hasta el gateway. Define esto en tus valores de Helm y luego ejecuta `helm upgrade`:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

Detrás de tu propio controlador de ingress (`ingress.enabled`), define en su lugar `externalTrafficPolicy: Local` en el Service del propio controlador. El chart hace interno el Service del gateway, para que el controlador sea la única vía de entrada, y define `trustedProxyHops` según la clase del controlador.

A load balancer that ends the connection itself, such as an AWS Classic Load Balancer, shows its own address whatever the policy: have it send the PROXY protocol, and set `nginx.proxyProtocol.enabled: true` with its addresses in `nginx.proxyProtocol.trustedAddresses`, as [Behind a load balancer that sends the PROXY protocol](https://github.com/OneUptime/oneuptime/blob/main/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) in the chart's guide shows; or put an ingress controller that reads the PROXY protocol in front, and bring people in through the chart's Ingress. Do not raise `trustedProxyHops` to make up for a shared address: past the proxies a visitor really passes through, it reads an entry the visitor writes.
:::

### Actualizaciones en vivo

Pages update on their own through a connection to `/realtime/socket`. A proxy in front of OneUptime that does not pass the `Upgrade` and `Connection` headers on stops WebSockets; one that closes connections that stay open cuts them; one that spreads a page's long-polling requests across App servers breaks the fallback. When none of a whole day's connections had a WebSocket, OneUptime says a proxy in front of it blocks WebSockets, with the fix for the proxy [the address check](#the-proxy-in-front-of-oneuptime) last named; one WebSocket connection clears it.

:::tabs
@tab Docker Compose
Tu proxy debe transmitir las cabeceras `Upgrade` y `Connection` para `/realtime/socket`, y mantener las conexiones abiertas más de un minuto. [Configura el proxy](/docs/installation/docker-compose#configura-el-proxy) tiene los ajustes para Caddy, NGINX y Traefik.
@tab Kubernetes
El gateway de OneUptime transmite los WebSockets. Detrás de tu propio controlador de ingress, aumenta sus tiempos de espera de lectura y de envío por encima de un minuto, y deja que transmita los WebSockets: consulta [Las actualizaciones en vivo no llegan al navegador](/docs/installation/kubernetes#las-actualizaciones-en-directo-no-llegan-al-navegador).
:::

### The proxy in front of OneUptime

`npm run doctor` and `diagnose.sh` have OneUptime open the address people open, through whatever stands in front of it, the way browsers and exporters do. Each thing that does not get through is a finding, with the line to change in the proxy that answered:

- **The host name.** OneUptime tells its own address, status pages and custom domains apart by the `Host` header, so the proxy must pass on the one the browser sent. Nginx: `proxy_set_header Host $host;`. Apache: `ProxyPreserveHost On`.
- **HTTPS.** A proxy that ends TLS must send `X-Forwarded-Proto: https`, or OneUptime writes `http://` links and does not keep sign-in cookies on HTTPS. Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSockets.** Live updates open a WebSocket on `/realtime/`. Without one, pages fall back to long-polling, which is slower and needs each page's requests to reach the same App server. Nginx: `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` and `proxy_set_header Connection "upgrade";`. Cloudflare: **WebSockets**, under **Network**.
- **Requests of 50 MB.** OneUptime takes requests of up to 50 MB: attachments, probes' screenshots, telemetry batches. Nginx refuses more than 1 MB unless told otherwise: `client_max_body_size 50M;`. ingress-nginx: the annotation `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP over gRPC.** Nothing to change unless exporters send OTLP over gRPC to this address. Then the proxy must speak HTTP/2 and pass `/opentelemetry.proto.collector.` on to port 4317, as [Through your own proxy](/docs/installation/docker-compose#a-través-de-tu-propio-proxy) shows.

OneUptime tells the proxy by its answers: its `Server` and `Via` headers, and its error pages. Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare, and AWS's and Google Cloud's load balancers each get their own line; any other gets the lines of the usual ones. The check sends about 55 MB through the proxy, of which OneUptime keeps nothing. A `HOST` of the server's own, such as `localhost`, is not checked.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Change the line a finding names in your proxy, reload the proxy, then run `npm run doctor` again. [Configure the proxy](/docs/installation/docker-compose#configura-el-proxy) has configurations for Caddy and Nginx that let everything through. Without a proxy of your own, OneUptime's ingress answers, and lets everything through.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` runs the check from an app pod, through whatever fronts the release: [Check your installation](/docs/installation/kubernetes#comprobar-tu-instalación) says how to get it. The chart's gateway lets everything through, and so does an ingress controller of the `nginx` class (`ingress.enabled`), with the annotations the chart sets on its Ingress. For another class, add what its controller needs to `ingress.annotations` in your Helm values, then run `helm upgrade` and `diagnose.sh` again. A load balancer or CDN in front of the cluster is set up in its own console.
:::

### Certificado TLS

El certificado de uno de los dominios de OneUptime ha caducado, así que los navegadores lo rechazan. OneUptime renueva por sí mismo los certificados que obtuvo de Let's Encrypt; cuando la renovación falla, las causas habituales son un registro DNS que ya no apunta al servidor, o unos puertos 80 y 443 a los que Let's Encrypt no puede llegar.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

Apunta el registro DNS del dominio al servidor, abre los puertos 80 y 443 a internet y luego ejecuta `npm start`.
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Apunta el registro DNS del dominio al balanceador de carga del clúster y deja que Let's Encrypt llegue a los puertos 80 y 443. Con cert-manager, `kubectl describe certificate` dice por qué no se renovó.
:::

### Verificación de certificados TLS

`NODE_TLS_REJECT_UNAUTHORIZED=0` turns off certificate checks for every HTTPS connection OneUptime makes, so anyone on the network can read and change what it sends. Trust the certificate authority your network uses instead, with one setting: [Trust your own certificate authority](/docs/self-hosted/private-network-access#confiar-en-tu-propia-autoridad-de-certificación) has each step.

:::tabs
@tab Docker Compose
Remove `NODE_TLS_REJECT_UNAUTHORIZED` from the `docker-compose.override.yml` that sets it: `config.env` passes it, and `NODE_EXTRA_CA_CERTS`, to no container. Put your certificate authority's certificate in a PEM file on the server, and name it with `TRUSTED_CA_CERTIFICATES_FILE` in `config.env`. Then run `npm start`.
@tab Kubernetes
Set `ssl.skipVerification` to `false`, and remove `NODE_TLS_REJECT_UNAUTHORIZED` from any `extraEnv`. Give your certificate authority's certificate in `ssl.trustedCaBundle`, which mounts it in every pod that runs OneUptime's code. Then run `helm upgrade`.
:::

### Your own certificate authority

OneUptime trusts the certificate authorities of your own it is given, besides the public ones: for an SMTP relay, an SSO provider, a webhook, a monitored site or a proxy that inspects TLS. The finding says that the file of them could not be read or holds no certificate, so OneUptime refuses the servers they signed, or that one of them expires soon or has expired.

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

The second command lists the certificates in the file `TRUSTED_CA_CERTIFICATES_FILE` names: each one's expiry, then its subject. Put your certificate authorities' certificates in that file as PEM, renewed ones included, and let everyone read it (`chmod 644`). Then restart OneUptime: `npm stop`, then `npm start`. `npm run doctor` checks the file too.
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

The last command lists the certificates in the bundle: each one's expiry, then its subject; with `ssl.trustedCaBundle.pem`, put them in `ca.pem` yourself; with a key other than `ca.crt`, name it in place of `ca\.crt`. Put your certificate authorities' certificates in the bundle as PEM, renewed ones included. Then run `helm upgrade`, and restart OneUptime's pods when the bundle is a ConfigMap or Secret of yours: they read it as they start.
:::

[Trust your own certificate authority](/docs/self-hosted/private-network-access#confiar-en-tu-propia-autoridad-de-certificación) has each step.

### Certificados de dominios personalizados

OneUptime pide a Let's Encrypt un certificado para cada dominio personalizado que añaden los proyectos, y lo renueva por sí mismo. Cuando los pedidos de un dominio siguen fallando, el hallazgo lo nombra según de qué lado esté la causa:

- Una causa que solo puede corregir el proyecto del dominio, como su registro DNS o CAA: no cambia nada en este servidor. El **Estado** del dominio, en la página **Dominios personalizados** de su proyecto, dice por qué, y OneUptime sigue intentándolo.
- Una causa del lado de este servidor, como un puerto 80 al que Let's Encrypt no puede llegar, o Let's Encrypt fuera de alcance desde aquí: cada pedido registra el motivo de Let's Encrypt junto al dominio. Corrígela y OneUptime los renovará por sí mismo.

Un certificado que subió un proyecto solo lo renueva el proyecto: sube el renovado en su página **Dominios personalizados**.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep "Cannot order cert for domain"
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -issuer -dates
```

Lee también `npm run logs --services=worker` cuando se ejecuten los contenedores `worker`. Abre a internet el puerto 80 de este servidor y deja que llegue a Let's Encrypt.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "Cannot order cert for domain"
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -issuer -dates
```

Lee también `kubectl logs deploy/my-oneuptime-worker` con `worker.enabled`. Deja que Let's Encrypt llegue al puerto 80 a través de tu balanceador de carga o tu ingress, y que los pods lleguen a Let's Encrypt.
:::

## Ajustes, licencia y mensajería

### Configuración de entorno

Un ajuste que OneUptime leyó al arrancar tiene un valor que no puede usar, así que recurrió al valor predeterminado. El hallazgo nombra cada ajuste.

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

Corrige el valor en `config.env`: un número donde se espera un número, `true` o `false` para un interruptor. Luego ejecuta `npm start`.
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

Corrige el valor en tus valores de Helm y luego ejecuta `helm upgrade`.
:::

### Migración de arranque

Cada vez que OneUptime arranca, y en cada Job de migración en Kubernetes, sus migraciones de arranque aplican lo que define el entorno, como el proveedor de LLM de `GLOBAL_LLM_PROVIDER_*`. Una que falla se omite para que OneUptime arranque de todos modos, y lo que aplica queda sin aplicar. Su error, en la página **Migraciones** de Estado de OneUptime y en el registro, nombra lo que hay que corregir, casi siempre un ajuste. El hallazgo desaparece cuando la migración se ejecuta sin fallar.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -A 5 "Startup Migration Failed"
```

Corrige el ajuste en `config.env` y luego ejecuta `npm start`: OneUptime ejecuta sus migraciones de arranque al arrancar.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

Corrige el valor en tus valores de Helm y ejecuta `helm upgrade` o, cuando no cambie ningún valor, reinicia los pods de la aplicación: cada uno ejecuta las migraciones de arranque al arrancar.
:::

### Autenticación de dos factores para los administradores maestros

Un administrador maestro puede cambiar todos los ajustes de este servidor y gestionar todos los proyectos y usuarios, así que bastaría una contraseña robada para hacerse con el servidor. El hallazgo nombra a cada administrador maestro que inicia sesión solo con una contraseña. Cada uno activa la autenticación de dos factores en su propio perfil del Dashboard, como muestra [Activar la autenticación de dos factores](/docs/introduction/your-account#activar-la-autenticación-de-dos-factores). Quedan fuera los administradores maestros cuyas cuentas creó el inicio de sesión único: su proveedor de identidad pide el segundo factor.

:::tabs
@tab Docker Compose
`npm run doctor` nombra a los administradores maestros que aún inician sesión solo con una contraseña. Vuelve a ejecutarlo cuando hayan activado la autenticación de dos factores:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` nombra a los administradores maestros que aún inician sesión solo con una contraseña. Vuelve a ejecutarlo cuando hayan activado la autenticación de dos factores:

```bash
helm test my-oneuptime --logs
```
:::

### Licencia Enterprise

La licencia Enterprise ha caducado o no es válida, así que las funciones de la Enterprise Edition están restringidas. Abre **Ajustes > Licencia** en el Admin Dashboard para verla, y renuévala o sustitúyela allí. Las funciones de la Community Edition siguen funcionando.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -i license
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i license
```
:::

### Canal de mensajería

Las notificaciones a través de uno de los canales de mensajería del servidor, como WhatsApp o Telegram, están fallando, con el error que indica el hallazgo. Comprueba las credenciales del canal en su página, dentro de **Ajustes** en el Admin Dashboard, y envía desde allí un mensaje de prueba.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -i -E 'whatsapp|telegram'
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i -E 'whatsapp|telegram'
```
:::

### Canal personalizado

Los avisos a través de uno de los canales personalizados del servidor no llegan desde la hora que indica el hallazgo. El **Estado** del canal, en **Ajustes > Canales personalizados** del Admin Dashboard, dice por qué: el estado que respondió su servicio, o que el servicio no respondió a tiempo, rechazó la conexión, tiene un nombre de host que no se encuentra o un certificado TLS que OneUptime rechaza. Corrige el servicio y luego selecciona allí **Enviar prueba**: el siguiente aviso o prueba que llegue hace desaparecer el hallazgo. Consulta [Cuando un canal deja de entregar](/docs/self-hosted/custom-notification-channels#cuando-un-canal-deja-de-entregar).

Para ver si OneUptime llega al servicio, pregunta desde el propio servidor de OneUptime. Cualquier estado HTTP, incluso un estado de error, significa que sí llega; si no, el error dice por qué no:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app node -e "fetch(process.argv[1]).then((r) => console.log(r.status), (e) => console.log(e.cause || e))" '<channel URL>'
```
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-app -- node -e "fetch(process.argv[1]).then((r) => console.log(r.status), (e) => console.log(e.cause || e))" '<channel URL>'
```
:::

### Slack y Microsoft Teams

Los ajustes de las apps de Slack y Microsoft Teams son del servidor, así que cuando una deja de funcionar, deja de funcionar en todos los proyectos a la vez. Cada hallazgo dice qué está mal, con su corrección, y enlaza con la guía de su app: [Slack](/docs/self-hosted/slack-integration#cuando-estado-de-oneuptime-dice-que-la-app-de-slack-no-funciona) o [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#cuando-estado-de-oneuptime-dice-que-la-aplicación-de-microsoft-teams-no-funciona). Vuelve a copiar los valores de la página de tu app de Slack en api.slack.com, o del registro de aplicación en el portal de Azure, y luego defínelos:

:::tabs
@tab Docker Compose
```ini title="config.env"
SLACK_APP_CLIENT_ID=
SLACK_APP_CLIENT_SECRET=
SLACK_APP_SIGNING_SECRET=
MICROSOFT_TEAMS_APP_CLIENT_ID=
MICROSOFT_TEAMS_APP_CLIENT_SECRET=
MICROSOFT_TEAMS_APP_TENANT_ID=
```

Luego ejecuta `npm start`.
@tab Kubernetes
```yaml title="values.yaml"
slackApp:
  clientId:
  clientSecret:
  signingSecret:
microsoftTeamsApp:
  clientId:
  clientSecret:
  tenantId:
```

Luego ejecuta `helm upgrade`.
:::

### Los avisos de caídas no llegan a nadie

Cuando el correo de este servidor deja de funcionar, OneUptime no puede avisar por correo a los administradores maestros. Les avisa por push, en cada dispositivo en el que iniciaron sesión en la app de OneUptime, o por SMS, al número indicado en la tarjeta **Avisos de caídas** de **Ajustes > Notificaciones > Correos**, en el Admin Dashboard. El hallazgo dice que ninguna de las dos vías llegaría a nadie: ningún administrador maestro tiene un dispositivo al que llegue el push, y no hay ningún número al que enviar SMS. Inicia sesión en la app de OneUptime como administrador maestro, o indica en esa tarjeta un número al que enviar SMS, que usa los ajustes de SMS del propio servidor. Luego selecciona allí **Enviar prueba**: dice qué hizo cada vía. Consulta [Recibir un aviso cuando el correo o las sondas se detienen](/docs/emails/email-providers#recibir-un-aviso-cuando-el-correo-o-las-sondas-se-detienen).

:::tabs
@tab Docker Compose
`npm run doctor` lo indica hasta que el push o los SMS lleguen a un administrador maestro:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` lo indica hasta que el push o los SMS lleguen a un administrador maestro:

```bash
helm test my-oneuptime --logs
```
:::

### On-call pages failing

On-call pages failed to deliver in the last hour, across every project: the finding says how many, and the codes the providers answered with. **Delivery**, under **OneUptime Health** in the Admin Dashboard, lists each code with what it means, how many projects it affects, and whether those pages went through the server's settings or a project's own. Fix the settings or the provider account the code names: the server's on their page under **Settings** in the Admin Dashboard, and a project's own Twilio account, SMTP server or workspace connection in that project. Each message, and what the provider answered, is in its project's [notification logs](/docs/notifications/notification-logs).

The finding clears an hour after the failures stop:

:::tabs
@tab Docker Compose
`npm run doctor` lists it until then:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` lists it until then:

```bash
helm test my-oneuptime --logs
```
:::

### On-call policies that do not start

On-call policy runs could not be started in the last hour, so they paged nobody: the finding says how many. A run does not start when, for example, the database times out or its policy was deleted a moment before. The log names each run's policy, the incident, alert or episode it was for, and why, on a line with `could not be started`. That record's on-call tab shows the runs that did start: page anyone else it needs by hand. The finding clears an hour after the last run that did not start.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep "could not be started"
```

Read `npm run logs --services=worker` too when the `worker` containers run.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

Read `kubectl logs deploy/my-oneuptime-worker` too with `worker.enabled`.
:::

### Email bounces and spam complaints

The server's own mail service reported that too many of the emails the server sent in the last 24 hours bounced for good, or were marked as spam: see [Read bounces and spam complaints](/docs/emails/email-providers#leer-los-rebotes-y-las-quejas-de-spam). Mail services review an account whose bounce rate reaches 5% or whose complaint rate passes 0.1%, and Amazon SES may pause one at 10% or 0.5%: then every email the server sends fails. Both rates are on the **Bounces and Spam Complaints** card, on **Settings > Notifications > Emails** in the Admin Dashboard.

- Bounces: **Addresses the mail server refused**, on the same page, lists each address that bounced, and each project's **Email Log** marks the emails that did. Take those addresses off status page subscribers and notification methods.
- Spam complaints: send status page emails only to subscribers who asked for them, and keep unsubscribing one click away.

The rates count only the events the server took. A post it refused, and an event it could not save, are in the app's log:

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep -i "email event"
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -i "email event"
```
:::

## Seen from the host and the cluster

OneUptime checks itself from inside, so it cannot see a container of its own that keeps restarting, the server's disk filling up, or a pod that never starts. The scheduled doctor checks those from outside, and reports what it finds to OneUptime Health: under **Seen from the host** on Docker Compose, and **Seen from the cluster** on Kubernetes, each with the time of its last report. A finding to fix is told to the master admins once, as OneUptime's own findings are. A report holds each finding's words and fix, and never a log line or a setting.

- On Docker Compose, `npm start` schedules `npm run doctor -- --report` every 15 minutes, with a systemd timer, or a cron line where it cannot use systemd. `DOCTOR_SCHEDULE` in `config.env` says how often: `5m`, `10m`, `15m`, `30m` or `1h`, or `off`.
- On Kubernetes, the Helm chart's doctor CronJob runs `diagnose.sh` in OneUptime's namespace every 15 minutes. Its role reads OneUptime's pods, events, Jobs, Deployments, volume claims and autoscalers there, and neither a secret, a log nor a shell. `doctor.schedule.everyMinutes` in your Helm values says how often, and `doctor.schedule.enabled: false` turns it off.

### Seen from the host or the cluster

Each finding gives what the doctor found, and its fix. Run the doctor to see each in full:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Fix what it says. The next report leaves out what is fixed, and the finding goes.
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Fix what it says. The CronJob's next report leaves out what is fixed, and the finding goes.
:::

### No report from the scheduled doctor

OneUptime Health says so when no report came for twice the schedule: what only the host or the cluster sees is not checked until one comes.

:::tabs
@tab Docker Compose
See whether the schedule runs, and why a run did not report:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

Without systemd, `crontab -l` shows its line, or `/etc/cron.d/oneuptime-doctor` as root. `npm start` puts the schedule back. To stop it, set `DOCTOR_SCHEDULE=off` in `config.env` and run `npm start`.
@tab Kubernetes
See the CronJob's last runs, and read one's log:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

To stop it, set `doctor.schedule.enabled` to `false` in your Helm values and run `helm upgrade`. OneUptime Health stops waiting for its reports 7 days after the last one.
:::

## Comprobaciones que no se pudieron ejecutar

OneUptime dice cuándo no pudo leer lo que comprueba, en lugar de darlo por bueno: los relojes de sus almacenes de datos, si rechaza telemetría o si `ENCRYPTION_SECRET` es la clave con la que se cifró la base de datos. El motivo está en el registro de la aplicación, en una línea que nombra `AdminHealth`. Casi siempre, un almacén de datos no respondió: corrige primero ese hallazgo. Luego elige **Volver a comprobar**.

:::tabs
@tab Docker Compose
```bash
npm run logs --services=app | grep AdminHealth
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep AdminHealth
```
:::

## Hallazgos con una guía propia

Estos hallazgos enlazan con la guía que los trata, para Docker Compose y Kubernetes:

| Hallazgo | Guía |
| --- | --- |
| Migraciones de la base de datos fallidas o aún en curso, y una actualización que se detuvo | [Volver a ejecutar las migraciones](/docs/installation/upgrading#vuelva-a-ejecutar-las-migraciones) |
| Trabajos en segundo plano, workers de colas, trabajos programados y las comprobaciones propias de OneUptime | [Cuando ningún servidor procesa las colas](/docs/self-hosted/architecture#cuando-ningún-servidor-procesa-las-colas) |
| Trabajos en segundo plano que siguen fallando | [Cuando los trabajos en segundo plano siguen fallando](/docs/self-hosted/architecture#cuando-los-trabajos-en-segundo-plano-siguen-fallando) |
| Trabajos programados que no se ejecutan, siguen fallando o se omiten | [Cuando un trabajo programado se detiene o sigue fallando](/docs/self-hosted/architecture#cuando-un-trabajo-programado-se-detiene-o-sigue-fallando) |
| Reinicios de procesos, memoria, bucle de eventos y procesos ausentes | [Cuando un proceso se reinicia una y otra vez](/docs/self-hosted/architecture#cuando-un-proceso-se-reinicia-una-y-otra-vez) |
| Versiones mezcladas, ajustes que difieren entre pods y la versión de una sonda global | [Cuando partes de OneUptime ejecutan versiones o ajustes distintos](/docs/self-hosted/architecture#cuando-partes-de-oneuptime-ejecutan-versiones-o-ajustes-distintos) |
| Runners globales | [Cuando un Runner global deja de enviar latidos](/docs/runbooks/agents#cuando-un-runner-global-deja-de-enviar-latidos) |
| Inserciones rechazadas por ClickHouse, tablas de solo lectura, Keeper e inserciones distribuidas | [Cuando ClickHouse rechaza la telemetría](/docs/self-hosted/clickhouse-disk#cuando-clickhouse-rechaza-la-telemetría) |
| Telemetría que superó su retención | [Telemetría que superó su retención](/docs/self-hosted/clickhouse-disk#telemetría-fuera-de-su-retención) |
| Disco de ClickHouse que, según la previsión, se llenará | [Cuando se llena](/docs/self-hosted/clickhouse-disk#cuándo-se-llena) |
| Latido | [Vigilar OneUptime desde fuera](/docs/installation/docker-compose#vigilar-oneuptime-desde-fuera), en [Kubernetes](/docs/installation/kubernetes#vigilar-oneuptime-desde-fuera) |
| Sin recepción, y telemetría perdida | [Cuando OneUptime no recibe datos](/docs/monitor/when-oneuptime-is-not-receiving) |
| Sondas globales con retraso, y la planificación de las sondas | [Una sonda va con retraso](/docs/probe/custom-probe#una-sonda-va-con-retraso) |
| Dirección, y el certificado que reciben las personas en ella | [Activar HTTPS](/docs/installation/self-hosting-guide#activar-https) |
| DNS y red | [Otras conexiones salientes](/docs/self-hosted/private-network-access#otras-conexiones-salientes) |
| Secreto de cifrado | [Cuando ENCRYPTION_SECRET no coincide con la base de datos](/docs/self-hosted/secrets#cuando-encryption_secret-no-coincide-con-la-base-de-datos), y [Rotar ENCRYPTION_SECRET](/docs/self-hosted/secrets#rotar-encryption_secret) para el que traía OneUptime |
| Registro de sondas globales | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| Clave del clúster | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| Contraseñas de los almacenes de datos | [Contraseñas de los almacenes de datos](/docs/self-hosted/secrets#contraseñas-de-los-almacenes-de-datos) |
| Correo entrante | [Configura OneUptime](/docs/self-hosted/sendgrid-inbound-email#configura-oneuptime) |
| Callbacks de Twilio rechazados | [Configura el acceso a la red](/docs/self-hosted/twilio-integration#3-configura-el-acceso-a-la-red) |
| Callbacks de Twilio que no llegan a este servidor | [Publicar callbacks desde un despliegue privado](/docs/self-hosted/twilio-integration#publicar-callbacks-desde-un-despliegue-privado) |
| Chart de Helm, en Kubernetes | [Sobre qué avisa el chart](/docs/installation/kubernetes#de-qué-avisa-el-chart) |
| Escrituras de telemetría | [Ajustes cuyo valor predeterminado cambió](/docs/installation/upgrading#ajustes-cuyo-valor-predeterminado-cambió) |
| Version, an upgrade in progress, and a database a newer version migrated | [Upgrading](/docs/installation/upgrading), on the standalone quickstart [Update the quickstart](/docs/installation/docker-compose#actualizar-el-inicio-rápido) |
| Datastore versions: older than OneUptime runs on, at their end of life, or newer than OneUptime is tested on | [Datastore versions](/docs/installation/upgrading#versiones-de-los-almacenes-de-datos) |
