# Estado de OneUptime

OneUptime se comprueba a sí mismo cada 5 minutos: sus bases de datos, sus trabajos en segundo plano, sus sondas, su dirección y sus ajustes. Lo que requiere atención aparece al principio de **Estado de OneUptime**, en el Admin Dashboard, lo más grave primero. En el servidor, `npm run doctor` en Docker Compose, `docker compose -f compose.quickstart.yml run --rm doctor` en el inicio rápido independiente, y `helm test` y `diagnose.sh` en Kubernetes, muestran los mismos hallazgos. Cada hallazgo enlaza con su sección de esta página, o con la guía que lo trata por completo.

:::cards
- [Antes de empezar](#antes-de-empezar): Dónde se listan los hallazgos y los comandos que usa esta página.
- [Almacenes de datos que no responden](#almacenes-de-datos-que-no-responden): PostgreSQL, ClickHouse y Valkey.
- [Salud de PostgreSQL](#salud-de-postgresql): Las conexiones, el pool de OneUptime, las esperas de bloqueo, las transacciones largas, las tablas hinchadas, la edad de los ID de transacción, el disco y los slots de replicación, la réplica de lectura, un pooler y el certificado TLS de PostgreSQL.
- [Salud de Valkey](#salud-de-valkey): Su política de expulsión, su memoria, sus conexiones y el guardado en disco.
- [Salud de ClickHouse](#salud-de-clickhouse): Las inserciones rechazadas, las mutaciones, las partes, su disco y su esquema.
- [Telemetría y relojes](#telemetría-y-relojes): La telemetría rechazada y los relojes que no coinciden.
- [Sondas](#sondas): El agrupamiento, los pings, el navegador sintético y las réplicas.
- [Dirección y certificados](#dirección-y-certificados): Las direcciones de los visitantes, las actualizaciones en vivo, el proxy delante de OneUptime, TLS y tu propia autoridad de certificación.
- [Ajustes, licencia y mensajería](#ajustes-licencia-y-mensajería): Las variables de entorno, las migraciones de arranque, la autenticación de dos factores de los administradores maestros, la licencia Enterprise, los canales de mensajería y los personalizados, y Slack y Microsoft Teams.
- [Visto desde el host y el clúster](#visto-desde-el-host-y-el-clúster): Lo que encontró el doctor programado en el servidor o en el clúster, y cuándo dejan de llegar sus informes.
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
npm run logs -- app
```
@tab Inicio rápido independiente
```bash
# What OneUptime says is wrong, with each fix
docker compose -f compose.quickstart.yml run --rm doctor

# The containers, and the last lines of one's log
docker compose -f compose.quickstart.yml ps
docker compose -f compose.quickstart.yml logs --tail=200 app
```

Ejecútalos junto a `compose.quickstart.yml`. El doctor se ejecuta con la propia imagen de OneUptime, así que no necesita ni el repositorio ni Node.js: consulta [Inicio rápido independiente](/docs/installation/docker-compose#inicio-rápido-independiente-sin-clonar-sin-nodejs).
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
npm run logs -- postgres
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

ClickHouse guarda los registros, las métricas, las trazas y los resultados de los monitores. Mientras no responde, no se guarda nada de eso. Los monitores de registros, métricas y trazas esperan a que responda. Los demás monitores, los incidentes y los avisos de guardia continúan. OneUptime también arranca sin él y lo usa en cuanto responde. Las causas habituales: su contenedor o su pod se detuvo, su disco está lleno o se quedó sin memoria.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- clickhouse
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

Valkey guarda la caché de OneUptime, sus contadores de límites de frecuencia y sus bloqueos, y transmite las actualizaciones en vivo. Mientras no responde, se detienen las actualizaciones en vivo y nadie puede iniciar sesión, porque no se pueden contar los intentos. Los monitores, los avisos de guardia y los demás trabajos en segundo plano continúan. OneUptime también arranca sin él y lo usa en cuanto responde. Las causas habituales: su contenedor o su pod se detuvo, se quedó sin memoria o la contraseña con la que se conecta OneUptime no es la de Valkey.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

El último comando responde `PONG` cuando Valkey funciona. Ejecuta `npm start` para volver a iniciarlo. Con tu propio Valkey, comprueba que `VALKEY_HOST` en `config.env` lo nombra y que el servidor puede alcanzarlo.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

`OOMKilled` en `kubectl describe pod`: aumenta `valkey.master.resources.limits.memory` y luego ejecuta `helm upgrade`.
:::

## Salud de PostgreSQL

### Conexiones de PostgreSQL

PostgreSQL está cerca de `max_connections`. Cuando todas las conexiones están ocupadas, rechaza las nuevas, y las solicitudes y los trabajos en segundo plano fallan.

Estado de OneUptime cuenta cada conexión frente a las que puede abrir el rol de OneUptime, y la juzga con una sola regla en sus hallazgos, en **Estado > Capacidad** y en sus correos, y en los avisos de caídas. Desde el 80 % conviene echarle un vistazo: Capacidad dice que está cerca de su límite y envía un correo a los administradores maestros. Desde el 90 % hay que arreglarlo: el correo de Capacidad se marca como crítico y sale un aviso de caída. El aviso dice que ha terminado cuando la cuenta vuelve a estar por debajo del 80 %.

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

El volumen de PostgreSQL se está llenando, o PostgreSQL rechazó una escritura porque su disco está lleno. Cada incidente, alerta, cambio de estado de un monitor y evento de guardia se guarda en PostgreSQL. Cuando su disco está lleno, rechaza todas las escrituras, y se detiene en cuanto no puede escribir su WAL: OneUptime se detiene con él. OneUptime compara todas las bases de datos y el WAL con el tamaño del volumen: merece un vistazo a partir del 80 % usado, y es algo que arreglar a partir del 90 %. **Estado > Capacidad** también envía un correo a los administradores maestros. Una escritura rechazada se notifica durante los 10 minutos siguientes a la última, en cualquier instalación. Cuando un slot de replicación que nada usa mantiene WAL en el volumen, el hallazgo lo nombra: consulta [Slot de replicación de PostgreSQL](#slot-de-replicación-de-postgresql).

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

Un almacenamiento como `local-path`, que usa k3s, `hostPath` o NFS no limita un volumen a su tamaño: el `df` de arriba muestra entonces el disco que hay debajo, con más espacio del que cuenta el hallazgo. Indica a OneUptime el tamaño de ese disco con `extraEnv` en tus valores de Helm, ejecuta `helm upgrade` y vuelve a definirlo cuando amplíes el disco:

```yaml title="values.yaml"
extraEnv:
  - name: POSTGRES_VOLUME_SIZE_BYTES
    value: 2Ti
```

Cuando ClickHouse también guarda sus datos en ese disco, el hallazgo **Disco de ClickHouse** vigila el disco entero.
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
npm run logs -- app | grep -i replica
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

Con `DATABASE_LOCK_TIMEOUT_MS` y `DATABASE_DISABLE_JIT` definidos, OneUptime pide a PostgreSQL `lock_timeout` y `jit=off` al conectarse. Un pooler de conexiones delante de PostgreSQL, como tu propio PgBouncer, los descartó, así que una consulta puede esperar un bloqueo indefinidamente.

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
npm run logs -- app | grep "TLS failed"
```
@tab Kubernetes
Mira lo que recibe la aplicación de tus valores:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

Define `externalPostgres.ssl.verify: true`, con la CA que firmó el certificado de PostgreSQL en `externalPostgres.ssl.ca`, salvo que lo firmara una CA pública, y ejecuta `helm upgrade`. Cuando el certificado no pasa la comprobación, OneUptime no se conecta, y la aplicación y el Job de migración registran por qué:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS failed"
```
:::

## Salud de Valkey

### Política de expulsión de Valkey

Valkey descarta claves para hacer sitio cuando su `maxmemory-policy` no es `noeviction`. Los bloqueos y los contadores de OneUptime viven en Valkey, así que puede descartar un bloqueo o un contador sin avisar.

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

Valkey está cerca de su `maxmemory`, o no tiene ninguno. Una vez lleno, rechaza las escrituras: nadie puede iniciar sesión y se rechaza la telemetría.

Estado de OneUptime la juzga con una sola regla en sus hallazgos, en **Estado > Capacidad** y en sus correos, y en los avisos de caídas. Desde el 70 % de `maxmemory` conviene echarle un vistazo: Capacidad dice que está cerca de su límite y envía un correo a los administradores maestros. Desde el 85 % hay que arreglarlo: OneUptime rechaza ahí la telemetría (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`, que pasa a ser algo que arreglar desde su propia línea cuando lo defines más bajo), el correo de Capacidad se marca como crítico y sale un aviso de caída. El aviso dice que ha terminado cuando Valkey vuelve a estar por debajo del 70 %. Un Valkey sin `maxmemory` también merece un vistazo: crece hasta que su servidor se queda sin memoria, y entonces lo matan.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

Aumenta `VALKEY_MAX_MEMORY` en `config.env` (`2gb` si está vacío) y luego ejecuta `npm start`. OneUptime no guarda allí ni telemetría ni trabajos en segundo plano, así que averigua qué lo llena, por ejemplo otro programa que use el mismo Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

Aumenta `valkey.master.resources.limits.memory` (el `maxmemory` de Valkey es una parte de ese valor) o define `valkey.maxmemory`. Luego ejecuta `helm upgrade`.
:::

### Expulsiones de claves en Valkey

Valkey ha descartado claves para hacer sitio, y con ellas contadores de límites de frecuencia, bloqueos o datos en caché. Ocurre cuando la política de expulsión no es `noeviction` y la memoria está llena. Corrige ambas cosas, como en [Política de expulsión de Valkey](#política-de-expulsión-de-valkey) y [Memoria de Valkey](#memoria-de-valkey).

Valkey cuenta las claves que expulsó desde el momento en que arrancó. Estado de OneUptime te dice cuántas expulsó en los últimos 30 minutos, con la cuenta desde que arrancó: guarda en Valkey una lectura de los contadores de Valkey cada pocos minutos, y las compara. Media hora después de la última expulsión, el hallazgo desaparece, y también el aviso de caída, sin reiniciar Valkey. Sin una lectura anterior, una cuenta en un Valkey que arrancó hace menos de una hora cuenta como reciente; la de un Valkey que lleva más tiempo en marcha no se dice, ya que OneUptime no puede saber cuándo ocurrió.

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

Valkey rechazó conexiones porque llegó a `maxclients`. Cuenta cada conexión de la aplicación y de los workers.

Como con las claves expulsadas, Estado de OneUptime te dice cuántas rechazó en los últimos 30 minutos, y el hallazgo desaparece media hora después de la última. Desde 100 en ese tiempo, hay que arreglarlo.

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
npm run logs -- valkey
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

### Valkey se reinició

Valkey se reinició en el último día: su contenedor o pod se reinició, se detuvo por su memoria o se movió a otro nodo, o su servidor se reinició. De forma predeterminada, Valkey no guarda nada en disco, así que vuelve vacío. No se pierde ningún trabajo en cola, ya que las colas de OneUptime están en PostgreSQL. Las cachés, los contadores de límites de frecuencia y los bloqueos que tenía Valkey, OneUptime los vuelve a crear sobre la marcha, así que lo que hay que hacer es averiguar por qué se reinició.

Valkey puede conservar lo que guarda tras un reinicio, con un coste: escribe cada cambio en disco, en un archivo de solo anexado que se sincroniza cada segundo, lo que ocupa espacio en disco y añade algo de latencia en un disco lento. En Kubernetes, además, su límite de memoria se fija más bajo, para dejar sitio a la reescritura del archivo.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs -- valkey
```

Para conservar lo que guarda Valkey tras un reinicio, define `VALKEY_APPEND_ONLY=yes` en `config.env` y luego ejecuta `npm start`. Valkey se reinicia una vez para activarlo, y ese reinicio no conserva lo que tenía.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

Para conservar lo que guarda Valkey tras un reinicio, define `valkey.master.persistence.enabled: true`, en un disco rápido, y luego ejecuta `helm upgrade`. Kubernetes no deja que una actualización añada un volumen al StatefulSet de Valkey, así que antes elimina el StatefulSet y deja su pod en marcha: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## Salud de ClickHouse

### Contrapresión de inserción en ClickHouse

ClickHouse está rechazando inserciones, así que OneUptime retiene la telemetría y sus workers esperan. Las causas habituales: su disco está casi lleno, las fusiones van con retraso ([Partes activas de ClickHouse](#partes-activas-de-clickhouse)) o se ejecutan demasiadas inserciones a la vez.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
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

OneUptime ya agrupa en lotes las inserciones de telemetría. Haz los lotes más grandes y menos numerosos: pon `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS=1` en `config.env`, y luego ejecuta `npm start`. Las inserciones se ejecutan entonces una tras otra, cada una con lo que llegó mientras tanto, y la telemetría nueva aparece uno o dos segundos más tarde. Da más CPU al servidor si las fusiones siguen yendo con retraso.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime ya agrupa en lotes las inserciones de telemetría. Haz los lotes más grandes y menos numerosos cuando solo un pod recibe telemetría: pon `app.telemetryFanInMaxConcurrentInserts` en `1` (lo mismo bajo `worker` con `worker.enabled`). Las inserciones se ejecutan entonces una tras otra, cada una con lo que llegó mientras tanto, y la telemetría nueva aparece uno o dos segundos más tarde. Con varios de estos pods, déjalo en `4`: ClickHouse une sus inserciones por sí mismo, y un número menor puede generar más partes. Da más CPU a ClickHouse con `clickhouse.resources`. Luego ejecuta `helm upgrade`.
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
npm run logs -- app | grep "ClickHouse schema sync"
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

OneUptime rechaza la telemetría que no puede procesar a tiempo y pide a los emisores que vuelvan a intentarlo más tarde. Rechaza la telemetría de todos los proyectos mientras Valkey usa más del `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` de su memoria. El búfer donde la telemetría espera a ClickHouse tiene sus propios límites: consulta [Búfer de telemetría casi lleno](#búfer-de-telemetría-casi-lleno). Los monitores siguen comprobando en ambos casos.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs -- app
```

Para todos los proyectos: da más memoria a Valkey con `VALKEY_MAX_MEMORY` en `config.env`. OneUptime no guarda allí ni telemetría ni trabajos en segundo plano, así que averigua qué lo llena, por ejemplo otro programa que use el mismo Valkey. Para un proyecto: define sus presupuestos en su página **Presupuestos de ingesta**. Luego ejecuta `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

Para todos los proyectos: aumenta `valkey.master.resources.limits.memory`. OneUptime no guarda allí ni telemetría ni trabajos en segundo plano, así que averigua qué lo llena, por ejemplo otro programa que use el mismo Valkey. Para un proyecto: define sus presupuestos en su página **Presupuestos de ingesta**. Luego ejecuta `helm upgrade`.
:::

### Búfer de telemetría casi lleno

Cada proceso de OneUptime que recibe telemetría la guarda en un búfer en su propio disco hasta que ClickHouse la almacena. Cuando ClickHouse almacena la telemetría más despacio de lo que llega, el búfer se llena: a partir del 85 %, el proceso rechaza la telemetría de todos los proyectos hasta que el búfer vuelve a bajar del 68 %, y a partir de la mitad, rechaza la telemetría de un proyecto que ocupa la mitad del búfer o más. Se pide a los emisores que vuelvan a intentarlo más tarde. Los monitores siguen comprobando en ambos casos.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Corrige primero lo que frena a ClickHouse: [Contrapresión de inserción en ClickHouse](#contrapresión-de-inserción-en-clickhouse) y [Disco de ClickHouse](#disco-de-clickhouse) explican cómo. Para un proyecto que ocupa la mayor parte del búfer: define sus presupuestos en su página **Presupuestos de ingesta**. Para que el búfer pueda contener más mientras ClickHouse se pone al día, aumenta `TELEMETRY_FANIN_MAX_PENDING_BYTES` en `config.env`: el búfer puede crecer hasta cuatro veces ese valor en el disco. Luego ejecuta `npm start`.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Corrige primero lo que frena a ClickHouse: [Contrapresión de inserción en ClickHouse](#contrapresión-de-inserción-en-clickhouse) y [Disco de ClickHouse](#disco-de-clickhouse) explican cómo. Para un proyecto que ocupa la mayor parte del búfer: define sus presupuestos en su página **Presupuestos de ingesta**. Cada pod de la app tiene su propio búfer: para que pueda contener más mientras ClickHouse se pone al día, aumenta `app.telemetryFanInMaxPendingBytes`; el búfer puede crecer hasta cuatro veces ese valor en el disco del pod. Luego ejecuta `helm upgrade`.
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
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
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

Consulta [Qué necesita una sonda para hacer ping](/docs/probe/custom-probe#qué-necesita-una-sonda-para-hacer-ping).

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```

Las sondas `probe-1` y `probe-2` de OneUptime reciben `NET_RAW`. Si el hallazgo nombra `no-new-privileges`, tus archivos de Compose son más antiguos que la imagen de la sonda: ejecuta `npm run update`, que lleva ambos a la misma versión. Una sonda que ejecutas tú mismo: añade `--cap-add NET_RAW` a su `docker run`, o `cap_add: [NET_RAW]` a su servicio de Compose.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

El chart define el sysctl `net.ipv4.ping_group_range` como `0 2147483647` para los pods de sus sondas, de modo que hacen ping sin la capacidad `NET_RAW`. Si una sonda sigue sin poder hacer ping, añade ese sysctl a `probes.<name>.podSecurityContext.sysctls` en tus valores de Helm: una lista que definas ahí sustituye a la del chart.
:::

### Navegador sintético de la sonda

La sonda no puede ejecutar comprobaciones sintéticas de navegador, porque ningún `browser-runner` le responde. Los navegadores se ejecutan en un segundo contenedor junto a la sonda. El hallazgo dice qué encontró la sonda, y un monitor sintético que ninguna otra sonda comprueba no se comprueba hasta que responda.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- browser-runner
```

`npm start` inicia `browser-runner` junto a `probe-1`: ejecútalo cuando la lista no tenga ninguno. Cuando el registro diga que el puerto 4100 está en uso, pon en `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT`, en `config.env`, un puerto libre y luego ejecuta `npm start`. Una sonda que ejecutes tú, o `probe-2`, necesita uno propio: consulta [Ejecutar monitores sintéticos](/docs/probe/custom-probe#ejecutar-monitores-sintéticos).
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one -c browser-runner --tail=200
```

El chart ejecuta `browser-runner` en el pod de cada sonda. Cuando el pod no tiene ese contenedor, `probes.<name>.browserRunner.enabled` es `false` en tus valores de Helm: ponlo en `true` y luego ejecuta `helm upgrade`. Una sonda que ejecutes tú necesita uno propio: consulta [Ejecutar monitores sintéticos](/docs/probe/custom-probe#ejecutar-monitores-sintéticos).
:::

Una sonda anterior a la 18.8 ejecuta ella misma los navegadores. Actualízala, o dale Chromium y al menos 512 MiB de `/dev/shm`.

### Estado de réplicas de la sonda

Algunas copias de una sonda tienen problemas, así que sus monitores se comprueban tarde o no se comprueban. Cada tipo de problema es un hallazgo propio: nombra las copias por su hostname, y el ajuste que corresponde a ese tipo. En **Réplicas de sondas**, en la página **Sondas globales** de Estado de OneUptime, cada copia de cada sonda conectada aparece con su hostname, su versión, cuándo informó por última vez y qué le pasa.

- **Resultados descartados**: la sonda no pudo entregar resultados de comprobaciones a OneUptime. OneUptime se estaba reiniciando o estaba fuera de su alcance, o respondió que estaba ocupado porque su cola estaba llena, y el registro de la sonda dice cuál de estas cosas pasó. Ningún ajuste de la sonda los recupera: corrige eso y luego reinicia la sonda, ya que el recuento corre desde que arrancó.
- **Comprobaciones sintéticas en espera**: tiene más comprobaciones sintéticas de las que ejecuta a la vez. Deja que ejecute más y dale la memoria que necesitan: hasta 1,5 GiB cada una.
- **Sondeos de dispositivos en espera**: sondea a la vez tantos dispositivos de red como tiene permitido. Deja que sondee más y dale la CPU correspondiente.
- **Falta de CPU**: se bloquea, así que sus comprobaciones pueden agotar el tiempo de espera y sus monitores parecer caídos. Dale más CPU.

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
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

- Comprobaciones sintéticas en espera: aumenta `probes.<name>.syntheticMonitorMaxConcurrency`, y `probes.<name>.browserRunner.resources.limits.memory` en proporción, unos 1,5 GiB por cada una. La sonda ejecuta a la vez tantas como quepan en su límite de memoria, hasta 4: mientras el límite la restrinja a menos, auméntalo.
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
kubectl exec deploy/my-oneuptime-probe-one -- oneuptime in-container date
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
```

Activa la sincronización horaria en el nodo cuyo reloj va desfasado.
:::

### Acceso a internet de la sonda

Una sonda global llegaba a internet y luego perdió el acceso. Al arrancar, y cada diez minutos, consulta sitios conocidos por HTTPS, a través de su propia configuración de proxy, y desde la hora que indica el hallazgo no ha llegado a ninguno. Hasta que vuelva a llegar a ellos, retiene los resultados de sus comprobaciones fallidas de direcciones públicas, para que sus monitores conserven su estado en lugar de abrir cada uno un incidente, y sigue informando de sus comprobaciones de direcciones privadas. Una ejecución de **Probar monitor** nunca se retiene. Restablece la salida a internet de la sonda: sus reglas de firewall, su proxy (`HTTP_PROXY`, `HTTPS_PROXY`), su resolvedor DNS y su puerta de enlace NAT. Una sonda que no ha llegado a esos sitios desde que arrancó se considera aislada (air-gapped) e informa de sus comprobaciones fallidas como antes. Una sonda que ejecutas tú mismo las informa todas con `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false`.

Para informar de cada comprobación fallida de una dirección pública en lugar de retenerla mientras una sonda global está sin conexión, establece `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` en `config.env` (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` para `probe-2`) y ejecuta `npm start` con Docker Compose, o establece `probes.<name>.holdResultsWhenOffline: false` en tus valores de Helm y ejecuta `helm upgrade` en Kubernetes. En una red mantenida fuera de internet a propósito, desactiva la propia comprobación en los mismos lugares, con `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` o `probes.<name>.internetAccessCheckEnabled: false`: la sonda no consulta entonces ninguno de esos sitios, y este hallazgo no aparece para ella.

El registro de la sonda dice cuándo perdió el acceso, por qué y cuándo volvió a llegar a internet:

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1 | grep -i internet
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
npm run logs -- probe-1
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```
:::

### Una sonda global dejó de informar

Una sonda global no ha informado desde la hora que nombra el hallazgo, mientras otra sonda global sigue informando. Sus monitores solo los comprueban sus otras sondas, y un monitor que ninguna otra sonda comprueba no se comprueba en absoluto: el hallazgo dice cuántos hay de cada. Las causas habituales: su contenedor o su pod se detuvo o se reinicia una y otra vez, no puede llegar a la dirección de OneUptime, o el servidor ya no conoce su clave. Si ya no la ejecutas, pasa sus monitores a otra sonda global con **Mover monitores** en **Ajustes > Sondas globales**, y después elimínala allí.

:::tabs
@tab Docker Compose
Mira si está en marcha y lee por qué se detuvo:

```bash
npm run ps
npm run logs -- probe-1
```

Después ejecuta `npm start` para volver a iniciarla. Para la segunda sonda, usa `probe-2`.
@tab Kubernetes
Mira si está en marcha y lee por qué se detuvo:

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Después vuelve a iniciarla con `kubectl rollout restart deploy/my-oneuptime-probe-one`. Cada sonda de `probes` en los valores de Helm se ejecuta como `my-oneuptime-probe-<key>`.
:::

## Dirección y certificados

**Red y dominios**, en **Estado de OneUptime** en el Admin Dashboard, muestra en una sola página lo que comprueba esta sección, con la solución de cada cosa que falla: tu dirección abierta como la abren los visitantes (su nombre, el nombre de host y el HTTPS con que llega a OneUptime, los WebSockets, las solicitudes de 50 MB, OTLP sobre gRPC, HSTS y el certificado que recibe la gente), cómo distingue OneUptime las direcciones de los visitantes, cuántos dominios personalizados tienen los proyectos, cuántos de sus certificados no se renuevan o caducan y por qué, y cada servicio fuera del servidor que usan sus ajustes, al que se llega directamente o a través de tu proxy de salida. Solo pregunta a los hosts que nombran tus ajustes. Cuenta los dominios personalizados sin nombrar ninguno: cada uno es de su proyecto, cuya **Salud de la configuración** dice qué le pasa. Al abrir la página se muestra lo que encontraron las últimas comprobaciones, y se ejecutan cuando ninguna se ejecutó en el último día; **Volver a ejecutar** las ejecuta ahora. **Copiar para soporte** lo copia todo, y el Paquete de soporte lleva lo mismo en `networkAndDomains`.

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

`TRUSTED_PROXY_HOPS=2` cuenta tu proxy y el ingress de OneUptime: añade uno por cada proxy adicional que añada datos a `X-Forwarded-For`, como una CDN. Luego ejecuta `npm start`. Con el proxy en otra máquina, deja que solo el proxy llegue a los puertos 80 y 443, con tu firewall. [Usar tu propio proxy inverso](/docs/installation/docker-compose#usar-tu-propio-proxy-inverso) tiene cada paso. Un balanceador de carga que termina él mismo cada conexión, como el de DigitalOcean o el de Hetzner, no añade ningún `X-Forwarded-For`: haz que envíe el protocolo PROXY y define `INGRESS_PROXY_PROTOCOL=true` con sus direcciones en `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`, como muestra [Detrás de un balanceador de carga que envía el protocolo PROXY](/docs/installation/docker-compose#detrás-de-un-balanceador-de-carga-que-envía-el-protocolo-proxy).
@tab Kubernetes
Con el Service del gateway del chart como `LoadBalancer` o `NodePort`, conserva la dirección de cada visitante en el camino hasta el gateway. Define esto en tus valores de Helm y luego ejecuta `helm upgrade`:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

Detrás de tu propio controlador de ingress (`ingress.enabled`), define en su lugar `externalTrafficPolicy: Local` en el Service del propio controlador. El chart hace interno el Service del gateway, para que el controlador sea la única vía de entrada, y define `trustedProxyHops` según la clase del controlador.

Un balanceador de carga que termina él mismo la conexión, como un AWS Classic Load Balancer, muestra su propia dirección sea cual sea la política: haz que envíe el protocolo PROXY y define `nginx.proxyProtocol.enabled: true` con sus direcciones en `nginx.proxyProtocol.trustedAddresses`, como muestra [Behind a load balancer that sends the PROXY protocol](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) en la guía del chart; o pon delante un controlador de ingress que lea el protocolo PROXY, y haz entrar a la gente a través del Ingress del chart. No aumentes `trustedProxyHops` para compensar una dirección compartida: más allá de los proxies por los que de verdad pasa un visitante, lee una entrada que escribe el visitante.
:::

### Actualizaciones en vivo

Las páginas se actualizan solas a través de una conexión a `/realtime/socket`. Un proxy delante de OneUptime que no transmite las cabeceras `Upgrade` y `Connection` detiene los WebSockets; uno que cierra las conexiones que siguen abiertas los corta; uno que reparte las solicitudes de long-polling de una página entre servidores App rompe la alternativa. Cuando ninguna de las conexiones de un día entero tuvo un WebSocket, OneUptime dice que un proxy delante de él bloquea los WebSockets, con la solución para el proxy que nombró por última vez [la comprobación de la dirección](#el-proxy-delante-de-oneuptime); una conexión WebSocket lo borra.

:::tabs
@tab Docker Compose
Tu proxy debe transmitir las cabeceras `Upgrade` y `Connection` para `/realtime/socket`, y mantener las conexiones abiertas más de un minuto. [Configura el proxy](/docs/installation/docker-compose#configura-el-proxy) tiene los ajustes para Caddy, NGINX y Traefik.
@tab Kubernetes
El gateway de OneUptime transmite los WebSockets. Detrás de tu propio controlador de ingress, aumenta sus tiempos de espera de lectura y de envío por encima de un minuto, y deja que transmita los WebSockets: consulta [Las actualizaciones en vivo no llegan al navegador](/docs/installation/kubernetes#las-actualizaciones-en-directo-no-llegan-al-navegador).
:::

### El proxy delante de OneUptime

`npm run doctor` y `diagnose.sh` hacen que OneUptime abra la dirección que abre la gente, a través de lo que tenga delante, como hacen los navegadores y los exportadores. Cada cosa que no pasa es un hallazgo, con la línea que cambiar en el proxy que respondió:

- **El nombre de host.** OneUptime distingue su propia dirección, las páginas de estado y los dominios personalizados por la cabecera `Host`, así que el proxy debe transmitir la que envió el navegador. Nginx: `proxy_set_header Host $host;`. Apache: `ProxyPreserveHost On`.
- **HTTPS.** Un proxy que termina TLS debe enviar `X-Forwarded-Proto: https`, o OneUptime escribe enlaces `http://` y no conserva las cookies de inicio de sesión en HTTPS. Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSockets.** Las actualizaciones en vivo abren un WebSocket en `/realtime/`. Sin él, las páginas recurren al long-polling, que es más lento y necesita que las solicitudes de cada página lleguen al mismo servidor App. Nginx: `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` y `proxy_set_header Connection "upgrade";`. Cloudflare: **WebSockets**, en **Network**.
- **Solicitudes de 50 MB.** OneUptime acepta solicitudes de hasta 50 MB: adjuntos, capturas de pantalla de las sondas, lotes de telemetría. Nginx rechaza más de 1 MB salvo que se le indique otra cosa: `client_max_body_size 50M;`. ingress-nginx: la anotación `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP sobre gRPC.** No hay nada que cambiar salvo que los exportadores envíen OTLP sobre gRPC a esta dirección. Entonces el proxy debe hablar HTTP/2 y estar configurado como explica [A través de tu propio proxy](/docs/installation/docker-compose#a-través-de-tu-propio-proxy).

OneUptime reconoce el proxy por sus respuestas: sus cabeceras `Server` y `Via`, y sus páginas de error. Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare y los balanceadores de carga de AWS y de Google Cloud reciben cada uno su propia línea; cualquier otro recibe las líneas de los habituales. La comprobación envía unos 55 MB a través del proxy, de los que OneUptime no guarda nada. Un `HOST` propio del servidor, como `localhost`, no se comprueba.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Cambia en tu proxy la línea que nombra un hallazgo, recarga el proxy y luego vuelve a ejecutar `npm run doctor`. [Configura el proxy](/docs/installation/docker-compose#configura-el-proxy) tiene configuraciones para Caddy y Nginx que dejan pasar todo. Sin un proxy propio, responde el ingress de OneUptime, y deja pasar todo.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` ejecuta la comprobación desde un pod de la aplicación, a través de lo que esté delante de la release: [Comprobar tu instalación](/docs/installation/kubernetes#comprobar-tu-instalación) dice cómo obtenerlo. El gateway del chart deja pasar todo, y también un controlador de ingress de la clase `nginx` (`ingress.enabled`), con las anotaciones que el chart define en su Ingress. Para otra clase, añade lo que necesita su controlador a `ingress.annotations` en tus valores de Helm, y luego vuelve a ejecutar `helm upgrade` y `diagnose.sh`. Un balanceador de carga o una CDN delante del clúster se configura en su propia consola.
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

### Certificados de dominios personalizados

OneUptime no puede renovar los certificados de los dominios personalizados de algunos proyectos, por una causa en este servidor: el puerto 80 está cerrado a internet, el servidor no puede llegar a Let's Encrypt, o su cuenta de Let's Encrypt ha alcanzado un límite. El hallazgo aparece cuando las renovaciones llevan un día fallando y a un certificado le quedan menos de tres semanas, así que hay tiempo antes de que los navegadores rechacen el dominio. Un dominio que falla por una causa propia, como su registro DNS, no se cuenta: en su lugar, sus propietarios del proyecto reciben un correo.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```

Abre el puerto 80 a internet, en el cortafuegos del servidor y en tu proveedor de nube, y haz que llegue a OneUptime: un proxy delante tiene que dejar pasar `/.well-known/acme-challenge/`. Deja que el servidor llegue a `acme-v02.api.letsencrypt.org` por HTTPS.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Deja que Let's Encrypt llegue al puerto 80 del balanceador de carga del clúster, y haz que un proxy delante de OneUptime deje pasar `/.well-known/acme-challenge/`. Deja que los pods de OneUptime lleguen a `acme-v02.api.letsencrypt.org` por HTTPS.
:::

No hay nada que reiniciar: OneUptime vuelve a intentarlo por sí mismo, como mucho seis horas después del último intento. **Red y dominios** cuenta los dominios personalizados que siguen sin renovarse, por motivo.

### Verificación de certificados TLS

`NODE_TLS_REJECT_UNAUTHORIZED=0` desactiva las comprobaciones de certificados en cada conexión HTTPS que abre OneUptime, así que cualquiera en la red puede leer y cambiar lo que envía. Confía en su lugar en la autoridad de certificación que usa tu red, con un solo ajuste: [Confiar en tu propia autoridad de certificación](/docs/self-hosted/private-network-access#confiar-en-tu-propia-autoridad-de-certificación) tiene cada paso.

:::tabs
@tab Docker Compose
Quita `NODE_TLS_REJECT_UNAUTHORIZED` del `docker-compose.override.yml` que lo define: `config.env` no lo pasa a ningún contenedor, ni tampoco `NODE_EXTRA_CA_CERTS`. Pon el certificado de tu autoridad de certificación en un archivo PEM en el servidor, y nómbralo con `TRUSTED_CA_CERTIFICATES_FILE` en `config.env`. Luego ejecuta `npm start`.
@tab Kubernetes
Define `ssl.skipVerification` en `false` y quita `NODE_TLS_REJECT_UNAUTHORIZED` de cualquier `extraEnv`. Indica el certificado de tu autoridad de certificación en `ssl.trustedCaBundle`, que lo monta en cada pod que ejecuta código de OneUptime. Luego ejecuta `helm upgrade`.
:::

### Tu propia autoridad de certificación

OneUptime confía en las autoridades de certificación propias que se le dan, además de en las públicas: para un relé SMTP, un proveedor de SSO, un webhook, un sitio monitorizado o un proxy que inspecciona TLS. El hallazgo dice que su archivo no se pudo leer o no contiene ningún certificado, así que OneUptime rechaza los servidores que firmaron, o que una de ellas caduca pronto o ha caducado.

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

El segundo comando lista los certificados del archivo que nombra `TRUSTED_CA_CERTIFICATES_FILE`: la caducidad de cada uno y después su sujeto. Pon en ese archivo los certificados de tus autoridades de certificación en PEM, incluidos los renovados, y deja que todos lo lean (`chmod 644`). Luego reinicia OneUptime: `npm stop` y después `npm start`. `npm run doctor` también comprueba el archivo.
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

El último comando lista los certificados del paquete: la caducidad de cada uno y después su sujeto; con `ssl.trustedCaBundle.pem`, ponlos tú en `ca.pem`; con una clave distinta de `ca.crt`, nómbrala en lugar de `ca\.crt`. Pon en el paquete los certificados de tus autoridades de certificación en PEM, incluidos los renovados. Luego ejecuta `helm upgrade`, y reinicia los pods de OneUptime cuando el paquete sea un ConfigMap o un Secret tuyo: lo leen al arrancar.
:::

[Confiar en tu propia autoridad de certificación](/docs/self-hosted/private-network-access#confiar-en-tu-propia-autoridad-de-certificación) tiene cada paso.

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
npm run logs -- app | grep -A 5 "Startup Migration Failed"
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

Un administrador maestro puede cambiar todos los ajustes de este servidor y gestionar todos los proyectos y usuarios, así que bastaría una contraseña robada para hacerse con el servidor. El hallazgo nombra a cada administrador maestro que inicia sesión solo con una contraseña. Cada uno activa la autenticación de dos factores en su propio perfil del Dashboard, como muestra [Activar la autenticación de dos factores](/docs/introduction/your-account#activar-la-autenticación-de-dos-factores). O activa **Exigir la autenticación de dos factores a todos los administradores maestros** en **Admin Dashboard > Ajustes > Autenticación**: cada uno configura entonces una aplicación de autenticación o una llave de seguridad en su siguiente inicio de sesión. Hasta que todos lo hayan hecho, el hallazgo no nombra a nadie: dice cuántos faltan, y no tienes que hacer nada. Quedan fuera los administradores maestros cuyas cuentas creó el inicio de sesión único: su proveedor de identidad pide el segundo factor.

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
npm run logs -- app | grep -i license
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
npm run logs -- app | grep -i -E 'whatsapp|telegram'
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
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime in-container fetch '<channel URL>'
```
@tab Kubernetes
```bash
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container fetch '<channel URL>'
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

Cuando el correo de este servidor deja de funcionar, OneUptime no puede avisar por correo a los administradores maestros. Les avisa por push, en cada dispositivo en el que iniciaron sesión en la app de OneUptime, o por SMS, al número indicado en la tarjeta **Avisos de caídas** de **Estado de OneUptime**, en el Admin Dashboard. El hallazgo dice que ninguna de las dos vías llegaría a nadie: ningún administrador maestro tiene un dispositivo al que llegue el push, y no hay ningún número al que enviar SMS. Inicia sesión en la app de OneUptime como administrador maestro, o indica en esa tarjeta un número al que enviar SMS, que usa los ajustes de SMS del propio servidor. Luego selecciona allí **Enviar prueba**: dice qué hizo cada vía. Consulta [Recibir un aviso cuando el correo o las sondas se detienen](/docs/emails/email-providers#recibir-un-aviso-cuando-el-correo-o-las-sondas-se-detienen).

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

### Avisos de guardia que fallan

Hubo avisos de guardia que no se entregaron en la última hora, en todos los proyectos: el hallazgo dice cuántos, y los códigos con los que respondieron los proveedores. **Entrega**, en **Estado de OneUptime** en el Admin Dashboard, lista cada código con lo que significa, a cuántos proyectos afecta y si esos avisos pasaron por los ajustes del servidor o por los propios de un proyecto. Corrige los ajustes o la cuenta del proveedor que nombra el código: los del servidor, en su página de **Ajustes** en el Admin Dashboard, y la cuenta de Twilio, el servidor SMTP o la conexión de espacio de trabajo propios de un proyecto, en ese proyecto. Cada mensaje, y lo que respondió el proveedor, está en los [registros de notificaciones](/docs/notifications/notification-logs) de su proyecto.

El hallazgo desaparece una hora después de que paren los fallos:

:::tabs
@tab Docker Compose
`npm run doctor` lo lista hasta entonces:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` lo lista hasta entonces:

```bash
helm test my-oneuptime --logs
```
:::

### Políticas de guardia que no se inician

Hubo ejecuciones de políticas de guardia que no se pudieron iniciar en la última hora, así que no avisaron a nadie: el hallazgo dice cuántas. Una ejecución no se inicia cuando, por ejemplo, se agota el tiempo de la base de datos o su política se eliminó un momento antes. El registro nombra la política de cada ejecución, el incidente, la alerta o el episodio para el que era, y el motivo, en una línea con `could not be started`. La pestaña de guardia de ese incidente, alerta o episodio muestra las ejecuciones que sí se iniciaron: avisa a mano a cualquier otra persona que necesite. El hallazgo desaparece una hora después de la última ejecución que no se inició.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep "could not be started"
```

Lee también `npm run logs -- worker` cuando se ejecutan los contenedores `worker`.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

Lee también `kubectl logs deploy/my-oneuptime-worker` con `worker.enabled`.
:::

### Rebotes de correos y quejas de spam

El propio servicio de correo del servidor informó de que demasiados de los correos que envió el servidor en las últimas 24 horas rebotaron de forma definitiva o se marcaron como spam: consulta [Leer los rebotes y las quejas de spam](/docs/emails/email-providers#leer-los-rebotes-y-las-quejas-de-spam). Los servicios de correo revisan una cuenta cuya tasa de rebotes llega al 5 % o cuya tasa de quejas supera el 0,1 %, y Amazon SES puede pausar una al 10 % o al 0,5 %: entonces falla cada correo que envía el servidor. Ambas tasas están en la tarjeta **Rebotes y quejas de spam**, en **Ajustes > Notificaciones > Correos** en el Admin Dashboard.

- Rebotes: **Direcciones rechazadas por el servidor de correo**, en la misma página, lista cada dirección que rebotó, y el **Registro de correos** de cada proyecto marca los correos que rebotaron. Quita esas direcciones de los suscriptores de las páginas de estado y de los métodos de notificación.
- Quejas de spam: envía los correos de las páginas de estado solo a los suscriptores que los pidieron, y mantén la baja a un clic.

Las tasas solo cuentan los eventos que aceptó el servidor. Un envío que rechazó, y un evento que no pudo guardar, están en el registro de la aplicación:

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "email event"
```
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -i "email event"
```
:::

## Visto desde el host y el clúster

OneUptime se comprueba desde dentro, así que no puede ver un contenedor propio que se reinicia una y otra vez, el disco del servidor llenándose o un pod que nunca arranca. El doctor programado comprueba eso desde fuera, e informa de lo que encuentra a Estado de OneUptime: en **Visto desde el host** en Docker Compose, y en **Visto desde el clúster** en Kubernetes, cada uno con la hora de su último informe. Un hallazgo que arreglar se comunica una vez a los administradores maestros, como los hallazgos propios de OneUptime. Un informe contiene las palabras y la solución de cada hallazgo, y nunca una línea de registro ni un ajuste.

- En Docker Compose, `npm start` programa `npm run doctor -- --report` cada 15 minutos, con un temporizador de systemd, o con una línea de cron donde no puede usar systemd. `DOCTOR_SCHEDULE` en `config.env` dice con qué frecuencia: `5m`, `10m`, `15m`, `30m` o `1h`, u `off`.
- En Kubernetes, el CronJob del doctor del chart de Helm ejecuta `diagnose.sh` en el namespace de OneUptime cada 15 minutos. Su rol lee allí los pods, los eventos, los Jobs, los Deployments, las reclamaciones de volumen y los escaladores automáticos de OneUptime, y ni un secreto, ni un registro, ni una shell. `doctor.schedule.everyMinutes` en tus valores de Helm dice con qué frecuencia, y `doctor.schedule.enabled: false` lo desactiva.

### Visto desde el host o el clúster

Cada hallazgo da lo que encontró el doctor, y su solución. Una comprobación que no se pudo ejecutar aparece debajo, con el motivo y lo que hay que hacer. Cuando el doctor no pudo comprobar nada, ese es el hallazgo, con el motivo y lo que necesita. Ejecuta el doctor para ver cada uno completo:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Arregla lo que dice. El siguiente informe deja fuera lo que está arreglado, y el hallazgo desaparece.
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Arregla lo que dice. El siguiente informe del CronJob deja fuera lo que está arreglado, y el hallazgo desaparece.
:::

### Ningún informe del doctor programado

Estado de OneUptime lo dice cuando no ha llegado ningún informe durante el doble de la frecuencia programada: lo que solo ven el host o el clúster no se comprueba hasta que llegue uno.

:::tabs
@tab Docker Compose
Mira si la programación se ejecuta, y por qué una ejecución no informó:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

Sin systemd, `crontab -l` muestra su línea, o `/etc/cron.d/oneuptime-doctor` como root. `npm start` vuelve a poner la programación. Para detenerla, define `DOCTOR_SCHEDULE=off` en `config.env` y ejecuta `npm start`.
@tab Kubernetes
Mira las últimas ejecuciones del CronJob y lee el registro de una:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

Un Job que falló dice por qué en su registro. Mientras OneUptime se instala o se actualiza, una ejecución que aún no lo encuentra listo termina sin error, y la siguiente vuelve a comprobar. Kubernetes elimina un Job fallido un día después de que termine.

Para detenerlo, define `doctor.schedule.enabled` en `false` en tus valores de Helm y ejecuta `helm upgrade`. Estado de OneUptime deja de esperar sus informes 7 días después del último.
:::

## Comprobaciones que no se pudieron ejecutar

OneUptime dice cuándo no pudo leer lo que comprueba, en lugar de darlo por bueno: los relojes de sus almacenes de datos, si rechaza telemetría o si `ENCRYPTION_SECRET` es la clave con la que se cifró la base de datos. El motivo está en el registro de la aplicación, en una línea que nombra `AdminHealth`. Casi siempre, un almacén de datos no respondió: corrige primero ese hallazgo. Luego elige **Volver a comprobar**.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep AdminHealth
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
| Versión, una actualización en curso y una base de datos que migró una versión más reciente | [Actualización](/docs/installation/upgrading), en el inicio rápido independiente [Actualizar el inicio rápido](/docs/installation/docker-compose#actualizar-el-inicio-rápido) |
| Versiones de los almacenes de datos: más antiguas que las que admite OneUptime, al final de su vida útil, o más recientes que aquellas con las que se prueba OneUptime | [Versiones de los almacenes de datos](/docs/installation/upgrading#versiones-de-los-almacenes-de-datos) |
