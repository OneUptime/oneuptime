# Trasladar OneUptime

Traslada un OneUptime autoalojado, con sus usuarios, monitores, incidentes, credenciales guardadas y sondas, a un servidor de Docker Compose nuevo, de Docker Compose a Kubernetes, a un clúster de Kubernetes nuevo, o del PostgreSQL incluido a uno que gestione tu proveedor de nube. Los comandos son los de OneUptime 18.4, sus scripts y su chart de Helm.

:::cards
- [Antes del traslado](#antes-del-traslado): El orden que sigue todo traslado, y por qué.
- [De Docker Compose a Docker Compose](#de-docker-compose-a-docker-compose): La misma instalación en un servidor nuevo.
- [De Docker Compose a Kubernetes](#de-docker-compose-a-kubernetes): De `config.env` al chart de Helm.
- [De Kubernetes a Kubernetes](#de-kubernetes-a-kubernetes): Una release en un clúster nuevo.
- [A un PostgreSQL gestionado](#a-un-postgresql-gestionado): Amazon RDS, Cloud SQL o Azure Database for PostgreSQL en lugar del incluido.
- [Ajustes y valores del chart](#ajustes-y-valores-del-chart): En qué valor del chart se convierte cada ajuste de `config.env`.
:::

## Antes del traslado

Todo traslado sigue los mismos pasos, en este orden:

1. **Primero, las claves.** Dale a la instalación nueva el `ENCRYPTION_SECRET` de la antigua y sus demás claves antes de que arranque por primera vez. OneUptime cifra con `ENCRYPTION_SECRET` las credenciales que guarda, y no arranca sobre una base de datos cifrada con otra clave. PostgreSQL toma su contraseña solo cuando crea su base de datos, y una sonda conserva sus monitores solo con su propia clave.
2. **La misma versión en ambas.** Actualiza primero la instalación antigua, y después instala esa versión en la nueva. Una copia de seguridad también se restaura en una versión más reciente, pero un traslado y una actualización a la vez dejan dos causas posibles para un mismo problema.
3. **Haz la copia de seguridad con OneUptime detenido.** Detén OneUptime, deja sus bases de datos en marcha y haz su copia de seguridad: después de la copia no se escribe nada.
4. **Restaura en una base de datos vacía.** OneUptime nunca ha arrancado sobre la base de datos de la instalación nueva.
5. **Traslada ClickHouse, o empieza sin tu telemetría.** ClickHouse contiene tus registros, trazas y métricas. Sus propios `BACKUP` y `RESTORE` los trasladan. Omite ambos, y la instalación nueva empieza sin ninguno.
6. **Inicia y comprueba.** OneUptime arranca solo cuando `ENCRYPTION_SECRET` es la clave con la que se cifraron sus datos. Inicia sesión, busca tus monitores y abre **Estado de OneUptime** en el Admin Dashboard: no muestra nada que corregir.
7. **Cambia el DNS y apunta tus sondas a la instalación nueva.** Mantén detenida la antigua: dos instalaciones con los mismos datos avisan las dos a tu equipo.

Donde funciona un Valkey, como en Kubernetes, contiene cachés, contadores, bloqueos y las aprobaciones de flujos de trabajo que nadie ha respondido aún, y nada de lo que hay en él se traslada: haz que respondan antes esas aprobaciones. Sin uno, como en Docker Compose, las aprobaciones están en PostgreSQL y se trasladan con él. Conserva la instalación antigua, sus volúmenes y sus copias de seguridad hasta que la nueva haya funcionado como esperas durante unos días.

En la Edición Enterprise, las copias de seguridad que hace el Admin Dashboard se restauran en la instalación nueva, con Docker Compose o con Kubernetes, así que también trasladan una instalación de Docker Compose al chart de Helm: consulta [Mudarse a un servidor nuevo](/docs/installation/backups#mudarse-a-un-servidor-nuevo). Su primer paso es el primer paso de esta página: las claves.

## De Docker Compose a Docker Compose

Ejecuta cada comando en la carpeta `oneuptime` del servidor que indica su paso.

:::steps
### Copiar config.env al servidor nuevo

En el servidor nuevo, clona la rama release, como hace [Instalar OneUptime](/docs/installation/docker-compose#instalar-oneuptime), y copia el `config.env` del servidor antiguo en la carpeta nueva. Pon la dirección y la carpeta de tu servidor antiguo en lugar de `you@old-server:oneuptime`:

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
scp you@old-server:oneuptime/config.env oneuptime/config.env
chmod 600 oneuptime/config.env
```

No ejecutes `npm start` todavía: el primer arranque crea las bases de datos, con las contraseñas de `config.env`. Deja `HOST` como está: lo usan los enlaces de los correos, las páginas de estado, las sondas y los agentes. Una clave que OneUptime lee de un archivo (consulta [Leer secretos desde archivos](/docs/self-hosted/hardening#leer-secretos-desde-archivos)) no está en `config.env`: copia también ese archivo y tu `docker-compose.override.yml`, a las mismas rutas.

### Actualizar el servidor antiguo

Actualiza el servidor antiguo a la última versión, como indica [Actualizar OneUptime](/docs/installation/docker-compose#actualizar-oneuptime), para que ambos ejecuten la misma versión:

```bash
git checkout release
npm run update
```

Después comprueba que la versión que ejecuta el servidor antiguo es la que contiene la carpeta nueva:

```bash
curl -s https://oneuptime.example.com/version
grep '"version"' package.json
```

Ejecuta la primera línea en cualquier lugar, con tu dirección, y la segunda en la carpeta `oneuptime` del servidor nuevo.

### Detener el servidor antiguo y hacer su copia de seguridad

En el servidor antiguo, detén OneUptime, inicia solo PostgreSQL y ClickHouse, y haz su copia de seguridad:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`npm run backup` escribe la copia de seguridad de PostgreSQL en `Backups/db-<date>T<time>Z-v<version>.backup`, y hace que ClickHouse escriba la suya, `move`, en su volumen. La última línea la copia a la carpeta `move-clickhouse`. La copia de seguridad de ClickHouse necesita espacio para sus datos dos veces: en su volumen y en `move-clickhouse`. Para dejar atrás tu telemetría, ejecuta solo `npm run backup`, y omite [Restaurar ClickHouse en el servidor nuevo](#restaurar-clickhouse-en-el-servidor-nuevo).

Después detén también las bases de datos del servidor antiguo:

```bash
npm stop
```

### Copiar las copias de seguridad al servidor nuevo

Desde el servidor antiguo:

```bash
scp -r Backups/db-<date>T<time>Z-v<version>.backup move-clickhouse you@new-server:oneuptime/
```

### Iniciar las bases de datos del servidor nuevo

En el servidor nuevo, inicia solo PostgreSQL y ClickHouse. PostgreSQL crea su base de datos con la contraseña de `config.env`, y la base de datos está vacía:

```bash
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
```

### Restaurar ClickHouse en el servidor nuevo

Pon la copia de seguridad de ClickHouse en su volumen, haz que sea de ClickHouse y restáurala:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse mkdir -p /var/lib/clickhouse/backups
sh Scripts/Install/WithConfig.sh docker compose cp move-clickhouse clickhouse:/var/lib/clickhouse/backups/move
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

La última línea imprime el id de la restauración y `RESTORED`. `oneuptime` es `CLICKHOUSE_DATABASE` en `config.env`: pon el tuyo en su lugar si lo cambiaste. ClickHouse va antes que PostgreSQL porque OneUptime arranca en cuanto PostgreSQL está restaurado, con el `npm start` de abajo.

### Restaurar PostgreSQL en el servidor nuevo

```bash
npm run restore -- --no-safety-backup ./db-<date>T<time>Z-v<version>.backup
npm start
```

`npm run restore` comprueba que `ENCRYPTION_SECRET` es la clave con la que se cifró la copia de seguridad, y se detiene si no lo es. Restaura la copia en una base de datos nueva, la actualiza a esta versión y la pone en lugar de la vacía. `--no-safety-backup` omite una copia de seguridad de la base de datos vacía. OneUptime no estaba en marcha, así que la restauración deja que lo inicie `npm start`, que termina con **OneUptime is up!** Consulta [Copia de seguridad y restauración](/docs/installation/docker-compose#copia-de-seguridad-y-restauración) para ver lo que hace la restauración en cada paso.

### Comprobar el servidor nuevo

OneUptime arrancó, así que `ENCRYPTION_SECRET` es la clave con la que se cifraron tus datos: OneUptime no arranca sobre una base de datos cifrada con otra. Inicia sesión con una cuenta del servidor antiguo, y busca tus proyectos, monitores e incidentes. En el Admin Dashboard, **Estado de OneUptime** no muestra nada que corregir. Después elimina las copias de la copia de seguridad de ClickHouse, en ambos servidores:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
rm -rf move-clickhouse
```

En el servidor antiguo, `move` está en el volumen `clickhouse`, que se queda como está hasta que eliminas el volumen.

### Apuntar el DNS al servidor nuevo

Apunta el registro DNS de `HOST` al servidor nuevo. Su sonda y su runner se ejecutan con las claves antiguas, así que son los del servidor antiguo, con sus monitores y todo. Las sondas, los agentes y los colectores que ejecutas en otros lugares se conectan a `HOST`, y siguen el registro DNS. Mantén detenido el servidor antiguo, con sus volúmenes, hasta que el nuevo haya funcionado como esperas durante unos días.
:::

## De Docker Compose a Kubernetes

`npm run export-helm-values` convierte `config.env` en los valores del chart de Helm, y los datos se trasladan como copias de seguridad. Define primero estas variables, en el equipo en el que ejecutas `helm` y `kubectl`:

```bash
RELEASE=my-oneuptime     # the release to install
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Exportar config.env a valores de Helm

En el servidor de Docker Compose, en la carpeta `oneuptime`:

```bash
npm run export-helm-values
```

Escribe `oneuptime-values.yaml`: los valores del chart para cada ajuste que `config.env` cambió respecto a `config.example.env`, y siempre para la dirección, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, las claves de la sonda y del runner y las contraseñas de las bases de datos. Un ajuste que OneUptime lee y para el que el chart no tiene un valor propio va a `extraEnv`. Imprime el valor en que se convirtió cada ajuste, y nombra cada ajuste que no trasladó, con el motivo: lee esa lista. El archivo contiene tus claves, así que guárdalo tan a salvo como `config.env`. Cópialo al equipo en el que ejecutas `helm`.

Un ajuste que sigue en un valor predeterminado que traía un `config.example.env` anterior, como `VAPID_SUBJECT=mailto:support@oneuptime.com`, no es uno que tú elegiste. Si `npm run update` cambia ese valor predeterminado por su cuenta, la exportación deja el ajuste al valor predeterminado del chart. Si `npm run update` te deja decidir, la exportación lo traslada. En ambos casos, la exportación nombra el ajuste y dice por qué. Un ajuste que nombra `ONEUPTIME_KEEP_OLD_DEFAULTS` se traslada como tuyo.

Un PostgreSQL, ClickHouse o Valkey propio, indicado en `DATABASE_HOST`, `CLICKHOUSE_HOST` o `VALKEY_HOST`, va a `externalPostgres`, `externalClickhouse` o `externalValkey`, y el del chart se desactiva. Tus datos ya están ahí: omite más abajo su copia de seguridad y su restauración.

### Instalar el chart en la misma versión

Averigua la versión que ejecuta el servidor de Docker Compose, y después instala el chart de esa versión, con los pods propios de OneUptime desactivados por ahora: `deployment.disableDeployments` inicia solo PostgreSQL, ClickHouse y Valkey.

```bash
curl -s https://oneuptime.example.com/version
VERSION=18.4.0           # the version it answered
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f oneuptime-values.yaml --set deployment.disableDeployments=true
```

Añade `-f values.yaml` con lo que el clúster necesita y Docker Compose no, como su ingress: consulta [Instalar el chart](/docs/installation/kubernetes#instalar-el-chart). Espera hasta que `kubectl get pods -n $NAMESPACE` muestre los pods de PostgreSQL, ClickHouse y Valkey en `Running`.

### Detener Docker Compose y hacer su copia de seguridad

En el servidor de Docker Compose, detén OneUptime, inicia solo PostgreSQL y ClickHouse, y haz su copia de seguridad:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
npm stop
```

Copia `Backups/db-<date>T<time>Z-v<version>.backup` y la carpeta `move-clickhouse` al equipo en el que ejecutas `kubectl`. Para dejar atrás tu telemetría, ejecuta solo `npm run backup`, y omite [Restaurar ClickHouse en Kubernetes](#restaurar-clickhouse-en-kubernetes).

### Restaurar PostgreSQL en Kubernetes

Copia el archivo de la copia de seguridad al pod de PostgreSQL, y comprueba que la base de datos está vacía:

```bash
DUMP=db-<date>T<time>Z-v<version>.backup
POD=$RELEASE-postgresql-0
kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -d oneuptimedb -Atc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'"
```

Imprime `0`: OneUptime no ha arrancado sobre ella. Restaura en ella la copia de seguridad, con las opciones que usa `npm run restore`, y después elimina el archivo copiado:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_restore -U postgres -d oneuptimedb --no-owner --no-acl --no-comments \
    --no-publications --no-subscriptions --no-security-labels --exit-on-error \
    /var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
```

`oneuptimedb` es la base de datos del chart, `postgresql.auth.database`, a la que se exportó un `DATABASE_NAME` propio. Estos pasos son para el PostgreSQL propio del chart. Para CloudNativePG, traslada primero los datos al PostgreSQL del chart, y después sigue [Migrar a CloudNativePG](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md).

### Restaurar ClickHouse en Kubernetes

Pon la copia de seguridad de ClickHouse en su pod, haz que sea de ClickHouse, restáurala y después elimina la copia:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- mkdir -p /var/lib/clickhouse/backups
kubectl cp -c clickhouse ./move-clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- rm -rf /var/lib/clickhouse/backups/move
```

La restauración imprime su id y `RESTORED`. Estos pasos son para el ClickHouse propio del chart, que guarda sus datos en el volumen del pod: necesita espacio para la copia de seguridad junto a los datos.

### Iniciar OneUptime en Kubernetes

Actualiza la release sin `deployment.disableDeployments`, con la misma versión y los mismos archivos de valores:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f oneuptime-values.yaml
```

Primero se ejecuta el Job de migración, sin nada que hacer sobre datos de esta versión, y después arrancan los pods de OneUptime. Cuando `kubectl get pods -n $NAMESPACE` muestre todos los pods en `Running` y listos, `helm test $RELEASE -n $NAMESPACE --logs` le pregunta a OneUptime qué le pasa. Inicia sesión con una cuenta del servidor de Docker Compose, busca tus monitores y abre **Estado de OneUptime** en el Admin Dashboard.

### Apuntar el DNS al clúster

Apunta el registro DNS de `HOST` al ingress del clúster. La sonda del chart, `probes.one`, tiene `GLOBAL_PROBE_1_KEY` como clave: es la `probe-1` del servidor de Docker Compose, con sus monitores y todo. Mantén detenido el servidor de Docker Compose, con sus volúmenes, hasta que el clúster haya funcionado como esperas durante unos días.
:::

## De Kubernetes a Kubernetes

Ejecuta cada comando con `kubectl` y `helm` en el clúster que indica su paso: `kubectl config use-context` cambia ambos. Define primero estas variables:

```bash
RELEASE=my-oneuptime     # the release, the same on both clusters
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Copiar los valores y las claves

En el clúster antiguo, guarda los valores de la release, e imprime las claves y contraseñas que creó el chart:

```bash
helm get values $RELEASE -n $NAMESPACE -o yaml > values.yaml
for name in secrets postgresql clickhouse valkey; do
  kubectl get secret "$RELEASE-$name" -n $NAMESPACE \
    -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
done
```

Define cada clave que imprime en `values.yaml`, con su nombre en el chart:

| Se imprime como | Defínela como |
| --- | --- |
| `oneuptime-secret` | `oneuptimeSecret` |
| `encryption-secret` | `encryptionSecret` |
| `register-probe-key` | `registerProbeKey` |
| `probe-<name>` | `probes.<name>.key` |
| `global-runner-key` | `globalRunner.key` |
| `postgres-password` | `postgresql.auth.postgresPassword` |
| `admin-password` | `clickhouse.auth.password` |
| `valkey-password` | `valkey.auth.password` |

Las claves que guardas en Secrets propios, indicados en los valores `existingSecret` o `externalSecrets`, se quedan ahí: crea esos Secrets también en el clúster nuevo. `values.yaml` contiene ahora tus claves: guárdalo tan a salvo como ellas.

### Instalar la misma versión en el clúster nuevo

`helm list -n $NAMESPACE` en el clúster antiguo muestra el chart que ejecuta la release, como `oneuptime-18.4.0`. Instala esa versión en el clúster nuevo, con los pods propios de OneUptime desactivados por ahora:

```bash
VERSION=18.4.0
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f values.yaml --set deployment.disableDeployments=true
```

### Detener el clúster antiguo y hacer su copia de seguridad

En el clúster antiguo, detén los pods de OneUptime, dejando sus bases de datos en marcha:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
  --reset-then-reuse-values --set deployment.disableDeployments=true
```

Haz un volcado de PostgreSQL en su pod, copia el volcado fuera, y comprueba que la copia es idéntica:

```bash
DUMP=oneuptime-move.dump
POD=$RELEASE-postgresql-0
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
sha256sum ./$DUMP
```

Después haz que ClickHouse haga su propia copia de seguridad, y cópiala fuera:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
echo "BACKUP DATABASE oneuptime TO File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl cp --retries=5 -c clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move ./move-clickhouse
```

El `BACKUP` imprime su id y `BACKUP_CREATED`. Para dejar atrás tu telemetría, omítelo.

### Restaurar en el clúster nuevo

En el clúster nuevo, restaura PostgreSQL y ClickHouse con los comandos de [Restaurar PostgreSQL en Kubernetes](#restaurar-postgresql-en-kubernetes) y [Restaurar ClickHouse en Kubernetes](#restaurar-clickhouse-en-kubernetes), con `DUMP=oneuptime-move.dump`.

### Iniciar OneUptime en el clúster nuevo

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```

Compruébalo como en [Iniciar OneUptime en Kubernetes](#iniciar-oneuptime-en-kubernetes).

### Apuntar el DNS al clúster nuevo

Apunta el registro DNS de `HOST` al ingress del clúster nuevo. Las sondas tienen sus claves antiguas, así que son las del clúster antiguo, con sus monitores y todo. Mantén detenida la release antigua, con sus volúmenes, hasta que el clúster nuevo haya funcionado como esperas durante unos días.
:::

## A un PostgreSQL gestionado

Traslada el PostgreSQL de OneUptime a uno que gestione tu proveedor de nube, como Amazon RDS, Google Cloud SQL o Azure Database for PostgreSQL. OneUptime, ClickHouse y las claves se quedan donde están.

:::steps
### Crear la base de datos

Crea un usuario para OneUptime en el PostgreSQL gestionado, y una base de datos de la que sea propietario. El usuario también puede crear bases de datos: `npm run restore` restaura en una base de datos nueva, y después le cambia el nombre.

```sql
CREATE USER oneuptime WITH PASSWORD '<password>' CREATEDB;
CREATE DATABASE oneuptimedb OWNER oneuptime;
```

En Docker Compose, usa la versión principal que ejecuta tu instalación, `POSTGRES_VERSION` en `config.env` (17 en una instalación nueva, 15 cuando no está definida): `npm run backup` hace el volcado con el `pg_dump` de esa versión, que no puede volcar un servidor más reciente.

### Detener OneUptime y hacer la copia de seguridad de PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres
npm run backup
```
@tab Kubernetes
Detén los pods de OneUptime y haz un volcado de PostgreSQL en su pod, como hace [Detener el clúster antiguo y hacer su copia de seguridad](#detener-el-clúster-antiguo-y-hacer-su-copia-de-seguridad), sin copiar el volcado fuera. `VERSION` es la versión del chart que ejecuta la release, que muestra `helm list -n $NAMESPACE`.
:::

### Apuntar OneUptime al PostgreSQL gestionado

:::tabs
@tab Docker Compose
Define estos ajustes en `config.env`, con la dirección de tu base de datos. Los ajustes `DATABASE_BACKUP_*` mantienen en ella la copia de seguridad nocturna, y los ajustes `DATABASE_RESTORE_*` son el destino donde restaura el paso siguiente:

```ini title="config.env"
DATABASE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_PORT=5432
DATABASE_USERNAME=oneuptime
DATABASE_PASSWORD=<password>
DATABASE_NAME=oneuptimedb
DATABASE_BACKUP_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_BACKUP_PORT=5432
DATABASE_BACKUP_USERNAME=oneuptime
DATABASE_BACKUP_NAME=oneuptimedb
DATABASE_RESTORE_HOST=oneuptime.abc123.eu-west-1.rds.amazonaws.com
DATABASE_RESTORE_PORT=5432
DATABASE_RESTORE_USERNAME=oneuptime
DATABASE_RESTORE_NAME=oneuptimedb
```

Cuando tu proveedor pida TLS, define `DATABASE_SSL_ENABLED=true` y `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, para que OneUptime compruebe el certificado de la base de datos. Pon la CA que lo firmó en `DATABASE_SSL_CA`, salvo que lo firmara una CA pública, como en Azure Database for PostgreSQL: Amazon RDS y Google Cloud SQL tienen la suya ([la CA que necesita cada proveedor](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Define `DATABASE_SSL_CERT` y `DATABASE_SSL_KEY` solo cuando pida un certificado de cliente.
@tab Kubernetes
Desactiva el PostgreSQL del chart, e indica el tuyo, en el `values.yaml` con el que se ejecuta la release:

```yaml title="values.yaml"
postgresql:
  enabled: false
externalPostgres:
  host: oneuptime.abc123.eu-west-1.rds.amazonaws.com
  port: 5432
  username: oneuptime
  password: <password>
  database: oneuptimedb
```

Cuando tu proveedor pida TLS, define `externalPostgres.ssl.enabled: true` y `externalPostgres.ssl.verify: true`, para que OneUptime compruebe el certificado de la base de datos, con la CA que lo firmó en `externalPostgres.ssl.ca`, salvo que lo firmara una CA pública ([la CA que necesita cada proveedor](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Define `externalPostgres.ssl.cert` y `externalPostgres.ssl.key` solo cuando pida un certificado de cliente.
:::

### Restaurar en el PostgreSQL gestionado

:::tabs
@tab Docker Compose
```bash
npm run restore -- --no-safety-backup
npm start
```
La restauración lleva la copia de seguridad más reciente, la que acabas de hacer, a una base de datos nueva del PostgreSQL gestionado, y la pone en lugar de la vacía. Después, `npm start` inicia OneUptime sobre ella.
@tab Kubernetes
Restaura el volcado desde el pod de PostgreSQL en el PostgreSQL gestionado, al que el pod tiene que poder llegar:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- env PGPASSWORD='<password>' \
  pg_restore -h oneuptime.abc123.eu-west-1.rds.amazonaws.com -U oneuptime -d oneuptimedb \
    --no-owner --no-acl --no-comments --no-publications --no-subscriptions \
    --no-security-labels --exit-on-error /var/lib/postgresql/data/$DUMP
```

Después inicia OneUptime con los valores nuevos:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```
:::

### Comprobar OneUptime en el PostgreSQL gestionado

Inicia sesión, busca tus monitores y abre **Estado de OneUptime** en el Admin Dashboard. Los datos del PostgreSQL incluido se quedan donde estaban: en Docker Compose, en el volumen `postgres`, con el que sigue ejecutándose el contenedor `postgres`, y en Kubernetes, en el `PersistentVolumeClaim` de `$RELEASE-postgresql`. Elimínalos cuando OneUptime haya funcionado sobre el gestionado como esperas durante unos días.
:::

## Ajustes y valores del chart

`npm run export-helm-values` le da al chart un valor para cada ajuste de `config.env` que tiene uno, y nombra los demás. Los que más necesita un traslado:

| `config.env` | El valor del chart |
| --- | --- |
| `HOST`, `HTTP_PROTOCOL` | `host`, `httpProtocol` |
| `ENCRYPTION_SECRET` | `encryptionSecret` |
| `ONEUPTIME_SECRET` | `oneuptimeSecret` |
| `REGISTER_PROBE_KEY` | `registerProbeKey` |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_1_NAME`, `GLOBAL_PROBE_1_DESCRIPTION` | `probes.one.key`, `probes.one.name`, `probes.one.description` |
| `GLOBAL_RUNNER_KEY` | `globalRunner.key` |
| `DATABASE_PASSWORD` | `postgresql.auth.postgresPassword`, o `externalPostgres.password` |
| `DATABASE_HOST`, `DATABASE_PORT`, `DATABASE_USERNAME`, `DATABASE_NAME` | `externalPostgres.host`, `externalPostgres.port`, `externalPostgres.username`, `externalPostgres.database` |
| `DATABASE_SSL_CA`, `DATABASE_SSL_CERT`, `DATABASE_SSL_KEY` | `externalPostgres.ssl.ca`, `externalPostgres.ssl.cert`, `externalPostgres.ssl.key` |
| `DATABASE_SSL_ENABLED`, `DATABASE_SSL_REJECT_UNAUTHORIZED` | `externalPostgres.ssl.enabled`, `externalPostgres.ssl.verify` |
| `CLICKHOUSE_PASSWORD` | `clickhouse.auth.password`, o `externalClickhouse.password` |
| `CLICKHOUSE_HOST`, `CLICKHOUSE_PORT`, `CLICKHOUSE_USER`, `CLICKHOUSE_DATABASE` | `externalClickhouse.host`, `externalClickhouse.port`, `externalClickhouse.username`, `externalClickhouse.database` |
| `VALKEY_PASSWORD` | `valkey.auth.password`, o `externalValkey.password` |
| `VALKEY_HOST`, `VALKEY_PORT`, `VALKEY_USERNAME`, `VALKEY_DB` | `externalValkey.host`, `externalValkey.port`, `externalValkey.username`, `externalValkey.database` |
| `VALKEY_TLS_ENABLED`, `VALKEY_TLS_CA` | `externalValkey.tls.enabled`, `externalValkey.tls.ca` |
| `APP_TAG` de la Edición Enterprise, o `IS_ENTERPRISE_EDITION` | `image.type: enterprise-edition` |
| `PROVISION_SSL`, `LETS_ENCRYPT_NOTIFICATION_EMAIL`, `LETS_ENCRYPT_ACCOUNT_KEY` | `ssl.provision`, `letsEncrypt.email`, `letsEncrypt.accountKey` |
| `GLOBAL_EMAIL_*` | `email.*` |
| `GLOBAL_TWILIO_*` | `twilio.*` |
| Un ajuste que OneUptime lee y para el que el chart no tiene valor, como `HSTS_MAX_AGE_SECONDS` | `extraEnv` |

Cuando `DATABASE_HOST`, `CLICKHOUSE_HOST` o `VALKEY_HOST` indican un servidor propio, el del chart se desactiva: `postgresql.enabled`, `clickhouse.enabled` o `valkey.enabled` es `false`. La versión del chart elige las imágenes, así que la versión de `APP_TAG` es la `--version` que instalas.

## Solución de problemas

:::details RESTORE dice que una tabla ya contiene datos
OneUptime arrancó sobre el ClickHouse nuevo antes de la restauración, y escribió en él. Vuelve a detener OneUptime, dejando las bases de datos en marcha, y después elimina la base de datos de ClickHouse de la instalación nueva, que todavía no contiene nada tuyo, y vuelve a restaurar. En Docker Compose:

```bash
echo "DROP DATABASE oneuptime ON CLUSTER 'oneuptime' SYNC" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

En Kubernetes, envía la misma línea a `clickhouse-client` en el pod de ClickHouse, como hace la restauración.
:::

:::details RESTORE dice Permission denied
Los archivos copiados de la copia de seguridad pertenecen al usuario que los copió, y ClickHouse no puede leerlos. Vuelve a ejecutar la línea `chown` de la restauración, y después la restauración.
:::

:::details La copia de seguridad dice que la copia File ya existe
Un intento anterior dejó su copia de seguridad en el volumen de ClickHouse. Elimínala, y después vuelve a hacer la copia de seguridad. En Docker Compose:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
```

En Kubernetes, ejecuta `rm -rf /var/lib/clickhouse/backups/move` en el pod de ClickHouse.
:::

:::details pg_restore se detiene porque algo ya existe
OneUptime arrancó sobre la base de datos del chart antes de la restauración, y creó sus tablas. En la instalación nueva, donde la base de datos todavía no contiene nada tuyo, elimínala, vuelve a crearla y vuelve a restaurar:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE "oneuptimedb"' -c 'CREATE DATABASE "oneuptimedb"'
```
:::

:::details OneUptime no arranca: ENCRYPTION_SECRET no es la clave
La instalación nueva tiene un `ENCRYPTION_SECRET` distinto de aquel con el que se cifraron tus datos. Define el antiguo, como indica [Cuando ENCRYPTION_SECRET no coincide con la base de datos](/docs/self-hosted/secrets#cuando-encryption_secret-no-coincide-con-la-base-de-datos), y vuelve a iniciar OneUptime.
:::

## Próximos pasos

:::cards
- [Copias de seguridad](/docs/installation/backups): Las copias de seguridad programadas de la Edición Enterprise, que también trasladan una instalación.
- [Kubernetes y Helm](/docs/installation/kubernetes): Ejecuta OneUptime en tu propio clúster.
- [Secretos](/docs/self-hosted/secrets): Todas las claves de una instalación, y lo que rompe cambiarlas.
:::
