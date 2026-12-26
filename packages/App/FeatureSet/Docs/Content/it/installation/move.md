# Trasferire OneUptime

Trasferisci un OneUptime self-hosted, con i suoi utenti, monitor, incidenti, credenziali memorizzate e sonde, su un nuovo server Docker Compose, da Docker Compose a Kubernetes, su un nuovo cluster Kubernetes, oppure dal PostgreSQL incluso a uno gestito dal tuo provider cloud. I comandi sono quelli di OneUptime 18.4, dei suoi script e del suo chart Helm.

:::cards
- [Prima del trasferimento](#prima-del-trasferimento): L'ordine che ogni trasferimento rispetta, e perché.
- [Da Docker Compose a Docker Compose](#da-docker-compose-a-docker-compose): La stessa installazione su un nuovo server.
- [Da Docker Compose a Kubernetes](#da-docker-compose-a-kubernetes): Da `config.env` al chart Helm.
- [Da Kubernetes a Kubernetes](#da-kubernetes-a-kubernetes): Una release su un nuovo cluster.
- [Su un PostgreSQL gestito](#su-un-postgresql-gestito): Amazon RDS, Cloud SQL o Azure Database for PostgreSQL al posto di quello incluso.
- [Impostazioni e valori del chart](#impostazioni-e-valori-del-chart): Quale valore del chart diventa ogni impostazione di `config.env`.
:::

## Prima del trasferimento

Ogni trasferimento segue gli stessi passaggi, in quest'ordine:

1. **Prima le chiavi.** Dai alla nuova installazione l'`ENCRYPTION_SECRET` e le altre chiavi di quella vecchia prima che si avvii per la prima volta. OneUptime cifra le credenziali che memorizza con `ENCRYPTION_SECRET`, e non si avvia su un database cifrato con un'altra chiave. PostgreSQL prende la sua password solo quando crea il suo database, e una sonda mantiene i suoi monitor solo con la propria chiave.
2. **La stessa versione su entrambe.** Aggiorna prima la vecchia installazione, poi installa quella versione sulla nuova. Un backup si ripristina anche su una versione più recente, ma un trasferimento e un aggiornamento insieme lasciano due cause per un solo problema.
3. **Fai il backup con OneUptime fermo.** Ferma OneUptime, lascia in funzione i suoi database, e fanne il backup: dopo il backup non viene scritto nulla.
4. **Ripristina in un database vuoto.** Sul database della nuova installazione OneUptime non si è mai avviato.
5. **Trasferisci ClickHouse, oppure parti senza la tua telemetria.** ClickHouse contiene i tuoi log, le tracce e le metriche. I suoi `BACKUP` e `RESTORE` li trasferiscono. Se li salti entrambi, la nuova installazione parte senza.
6. **Avvia, e controlla.** OneUptime si avvia solo quando `ENCRYPTION_SECRET` è la chiave con cui sono stati cifrati i suoi dati. Accedi, trova i tuoi monitor e apri **Integrità di OneUptime** nell'Admin Dashboard: non elenca nulla da correggere.
7. **Cambia il DNS, e punta le tue sonde alla nuova installazione.** Tieni ferma quella vecchia: due installazioni degli stessi dati avvisano entrambe il tuo team.

Dove è in funzione un Valkey, come su Kubernetes, contiene cache, contatori, lock e le approvazioni dei flussi di lavoro a cui nessuno ha ancora risposto, e nulla di ciò che contiene viene trasferito: fai prima rispondere a quelle approvazioni. Senza, come su Docker Compose, le approvazioni sono in PostgreSQL e vengono trasferite con esso. Conserva la vecchia installazione, i suoi volumi e i suoi backup finché la nuova non ha funzionato come ti aspetti per qualche giorno.

Nell'Enterprise Edition, i backup creati dall'Admin Dashboard si ripristinano sulla nuova installazione, su Docker Compose o su Kubernetes, quindi trasferiscono un'installazione anche da Docker Compose al chart Helm: vedi [Passare a un nuovo server](/docs/installation/backups#passare-a-un-nuovo-server). Il suo primo passaggio è il primo passaggio di questa pagina: le chiavi.

## Da Docker Compose a Docker Compose

Esegui ogni comando nella cartella `oneuptime` del server che indica.

:::steps
### Copiare config.env sul nuovo server

Sul nuovo server, clona il branch della release, come fa [Installare OneUptime](/docs/installation/docker-compose#installare-oneuptime), e copia il `config.env` del vecchio server nella nuova cartella. Metti l'indirizzo e la cartella del tuo vecchio server al posto di `you@old-server:oneuptime`:

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
scp you@old-server:oneuptime/config.env oneuptime/config.env
chmod 600 oneuptime/config.env
```

Non eseguire ancora `npm start`: il primo avvio crea i database, con le password di `config.env`. Lascia `HOST` com'è: lo usano i link nelle email, le pagine di stato, le sonde e gli agenti. Una chiave che OneUptime legge da un file (vedi [Leggere i segreti dai file](/docs/self-hosted/hardening#leggere-i-segreti-dai-file)) non è in `config.env`: copia anche quel file e il tuo `docker-compose.override.yml`, negli stessi percorsi.

### Aggiornare il vecchio server

Aggiorna il vecchio server all'ultima release, come dice [Aggiornare OneUptime](/docs/installation/docker-compose#aggiornare-oneuptime), così entrambi eseguono la stessa versione:

```bash
git checkout release
npm run update
```

Poi controlla che la versione eseguita dal vecchio server sia quella contenuta nella nuova cartella:

```bash
curl -s https://oneuptime.example.com/version
grep '"version"' package.json
```

Esegui la prima riga ovunque, con il tuo indirizzo, e la seconda nella cartella `oneuptime` del nuovo server.

### Fermare il vecchio server e farne il backup

Sul vecchio server, ferma OneUptime, avvia solo PostgreSQL e ClickHouse, e fanne il backup:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
```

`npm run backup` scrive il backup di PostgreSQL in `Backups/db-<date>T<time>Z-v<version>.backup`, e fa scrivere a ClickHouse il proprio, `move`, nel suo volume. L'ultima riga lo copia nella cartella `move-clickhouse`. Il backup di ClickHouse richiede spazio per i suoi dati due volte: nel suo volume, e in `move-clickhouse`. Per lasciare indietro la tua telemetria, esegui solo `npm run backup`, e salta [Ripristinare ClickHouse sul nuovo server](#ripristinare-clickhouse-sul-nuovo-server).

Poi ferma anche i database del vecchio server:

```bash
npm stop
```

### Copiare i backup sul nuovo server

Dal vecchio server:

```bash
scp -r Backups/db-<date>T<time>Z-v<version>.backup move-clickhouse you@new-server:oneuptime/
```

### Avviare i database del nuovo server

Sul nuovo server, avvia solo PostgreSQL e ClickHouse. PostgreSQL crea il suo database con la password di `config.env`, e il database è vuoto:

```bash
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
```

### Ripristinare ClickHouse sul nuovo server

Copia il backup di ClickHouse nel suo volume, assegnalo a ClickHouse e ripristinalo:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse mkdir -p /var/lib/clickhouse/backups
sh Scripts/Install/WithConfig.sh docker compose cp move-clickhouse clickhouse:/var/lib/clickhouse/backups/move
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

L'ultima riga stampa l'id del ripristino e `RESTORED`. `oneuptime` è `CLICKHOUSE_DATABASE` in `config.env`: metti il tuo al suo posto se l'hai cambiato. ClickHouse viene prima di PostgreSQL perché OneUptime si avvia appena PostgreSQL è ripristinato, con il `npm start` qui sotto.

### Ripristinare PostgreSQL sul nuovo server

```bash
npm run restore -- --no-safety-backup ./db-<date>T<time>Z-v<version>.backup
npm start
```

`npm run restore` controlla che `ENCRYPTION_SECRET` sia la chiave con cui è stato cifrato il backup, e si ferma se non lo è. Ripristina il backup in un nuovo database, lo porta a questa versione e lo mette al posto di quello vuoto. `--no-safety-backup` evita il backup del database vuoto. OneUptime non era in funzione, quindi il ripristino lascia l'avvio a `npm start`, che termina con **OneUptime is up!** Vedi [Backup e ripristino](/docs/installation/docker-compose#backup-e-ripristino) per ciò che fa il ripristino a ogni passaggio.

### Controllare il nuovo server

OneUptime si è avviato, quindi `ENCRYPTION_SECRET` è la chiave con cui sono stati cifrati i tuoi dati: OneUptime non si avvia su un database cifrato con un'altra. Accedi con un account del vecchio server, e trova i tuoi progetti, monitor e incidenti. Nell'Admin Dashboard, **Integrità di OneUptime** non elenca nulla da correggere. Poi elimina le copie del backup di ClickHouse, su entrambi i server:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
rm -rf move-clickhouse
```

Sul vecchio server, `move` è nel volume `clickhouse`, che resta com'è finché non elimini il volume.

### Puntare il DNS al nuovo server

Punta il record DNS di `HOST` al nuovo server. La sua sonda e il suo runner girano con le vecchie chiavi, quindi sono quelli del vecchio server, monitor compresi. Le sonde, gli agenti e i collector che esegui altrove si collegano a `HOST`, e seguono il record DNS. Tieni fermo il vecchio server, con i suoi volumi, finché il nuovo non ha funzionato come ti aspetti per qualche giorno.
:::

## Da Docker Compose a Kubernetes

`npm run export-helm-values` trasforma `config.env` nei valori del chart Helm, e i dati si trasferiscono come backup. Imposta prima queste variabili, sul computer su cui esegui `helm` e `kubectl`:

```bash
RELEASE=my-oneuptime     # the release to install
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Esportare config.env in valori Helm

Sul server Docker Compose, nella cartella `oneuptime`:

```bash
npm run export-helm-values
```

Scrive `oneuptime-values.yaml`: i valori del chart per ogni impostazione che `config.env` ha cambiato rispetto a `config.example.env`, e sempre per l'indirizzo, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, le chiavi della sonda e del runner e le password dei database. Un'impostazione che OneUptime legge e per cui il chart non ha un valore proprio finisce in `extraEnv`. Stampa il valore diventato da ogni impostazione, e nomina ogni impostazione che non ha trasferito, con il motivo: leggi quell'elenco. Il file contiene le tue chiavi, quindi tienilo al sicuro quanto `config.env`. Copialo sul computer su cui esegui `helm`.

Un'impostazione ancora a un valore predefinito che un `config.example.env` più vecchio distribuiva, come `VAPID_SUBJECT=mailto:support@oneuptime.com`, non è una tua scelta. Se `npm run update` cambia da sé quel valore predefinito, l'esportazione lascia l'impostazione al valore predefinito del chart. Se `npm run update` lascia a te la decisione, l'esportazione la trasferisce. In entrambi i casi, l'esportazione nomina l'impostazione e dice perché. Un'impostazione che `ONEUPTIME_KEEP_OLD_DEFAULTS` nomina viene trasferita come tua.

Un tuo PostgreSQL, ClickHouse o Valkey, indicato da `DATABASE_HOST`, `CLICKHOUSE_HOST` o `VALKEY_HOST`, va in `externalPostgres`, `externalClickhouse` o `externalValkey`, e quello del chart viene disattivato. I tuoi dati sono già lì: salta il suo backup e il suo ripristino qui sotto.

### Installare il chart alla stessa versione

Trova la versione eseguita dal server Docker Compose, poi installa il chart di quella versione, con i pod di OneUptime per ora disattivati: `deployment.disableDeployments` avvia solo PostgreSQL, ClickHouse e Valkey.

```bash
curl -s https://oneuptime.example.com/version
VERSION=18.4.0           # the version it answered
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f oneuptime-values.yaml --set deployment.disableDeployments=true
```

Aggiungi `-f values.yaml` con ciò che serve al cluster e che Docker Compose non aveva, come il suo ingress: vedi [Installare il chart](/docs/installation/kubernetes#installare-il-chart). Attendi che `kubectl get pods -n $NAMESPACE` mostri i pod di PostgreSQL, ClickHouse e Valkey `Running`.

### Fermare Docker Compose e farne il backup

Sul server Docker Compose, ferma OneUptime, avvia solo PostgreSQL e ClickHouse, e fanne il backup:

```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres clickhouse
npm run backup -- --clickhouse-native-backup="File('move')"
sh Scripts/Install/WithConfig.sh docker compose cp clickhouse:/var/lib/clickhouse/backups/move ./move-clickhouse
npm stop
```

Copia `Backups/db-<date>T<time>Z-v<version>.backup` e la cartella `move-clickhouse` sul computer su cui esegui `kubectl`. Per lasciare indietro la tua telemetria, esegui solo `npm run backup`, e salta [Ripristinare ClickHouse su Kubernetes](#ripristinare-clickhouse-su-kubernetes).

### Ripristinare PostgreSQL su Kubernetes

Copia il backup nel pod di PostgreSQL, e controlla che il database sia vuoto:

```bash
DUMP=db-<date>T<time>Z-v<version>.backup
POD=$RELEASE-postgresql-0
kubectl cp --retries=5 -c postgresql ./$DUMP $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -d oneuptimedb -Atc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'"
```

Stampa `0`: OneUptime non si è avviato su di esso. Ripristina il backup in esso, con le opzioni che usa `npm run restore`, poi elimina la copia:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_restore -U postgres -d oneuptimedb --no-owner --no-acl --no-comments \
    --no-publications --no-subscriptions --no-security-labels --exit-on-error \
    /var/lib/postgresql/data/$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- rm /var/lib/postgresql/data/$DUMP
```

`oneuptimedb` è il database del chart, `postgresql.auth.database`, in cui è stato esportato un tuo `DATABASE_NAME`. Questi passaggi sono per il PostgreSQL del chart stesso. Per CloudNativePG, trasferisci prima su quello, poi segui [Migrating to CloudNativePG](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/MigratePostgresStandaloneToOperator.md).

### Ripristinare ClickHouse su Kubernetes

Copia il backup di ClickHouse nel suo pod, assegnalo a ClickHouse, ripristinalo, poi elimina la copia:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- mkdir -p /var/lib/clickhouse/backups
kubectl cp -c clickhouse ./move-clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- chown -R clickhouse:clickhouse /var/lib/clickhouse/backups/move
echo "RESTORE DATABASE oneuptime FROM File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl exec -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- rm -rf /var/lib/clickhouse/backups/move
```

Il ripristino stampa il suo id e `RESTORED`. Questi passaggi sono per il ClickHouse del chart stesso, che conserva i suoi dati nel volume del pod: richiede spazio per il backup accanto ai dati.

### Avviare OneUptime su Kubernetes

Aggiorna la release senza `deployment.disableDeployments`, con la stessa versione e gli stessi file di valori:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f oneuptime-values.yaml
```

Il Job di migrazione gira per primo, senza nulla da fare su dati di questa versione, poi si avviano i pod di OneUptime. Quando `kubectl get pods -n $NAMESPACE` mostra ogni pod `Running` e pronto, `helm test $RELEASE -n $NAMESPACE --logs` chiede a OneUptime cosa non va in sé stesso. Accedi con un account del server Docker Compose, trova i tuoi monitor e apri **Integrità di OneUptime** nell'Admin Dashboard.

### Puntare il DNS al cluster

Punta il record DNS di `HOST` all'ingress del cluster. La sonda del chart, `probes.one`, ha come chiave `GLOBAL_PROBE_1_KEY`: è la `probe-1` del server Docker Compose, monitor compresi. Tieni fermo il server Docker Compose, con i suoi volumi, finché il cluster non ha funzionato come ti aspetti per qualche giorno.
:::

## Da Kubernetes a Kubernetes

Esegui ogni comando con `kubectl` e `helm` sul cluster indicato dal suo passaggio: `kubectl config use-context` li cambia entrambi. Imposta prima queste variabili:

```bash
RELEASE=my-oneuptime     # the release, the same on both clusters
NAMESPACE=oneuptime      # and its namespace
```

:::steps
### Copiare i valori e le chiavi

Sul vecchio cluster, salva i valori della release, e stampa le chiavi e le password create dal chart:

```bash
helm get values $RELEASE -n $NAMESPACE -o yaml > values.yaml
for name in secrets postgresql clickhouse valkey; do
  kubectl get secret "$RELEASE-$name" -n $NAMESPACE \
    -o go-template='{{range $k, $v := .data}}{{$k}}: {{$v | base64decode}}{{"\n"}}{{end}}'
done
```

Imposta ogni chiave che stampa in `values.yaml`, sotto il suo nome nel chart:

| Stampata come | Impostala come |
| --- | --- |
| `oneuptime-secret` | `oneuptimeSecret` |
| `encryption-secret` | `encryptionSecret` |
| `register-probe-key` | `registerProbeKey` |
| `probe-<name>` | `probes.<name>.key` |
| `global-runner-key` | `globalRunner.key` |
| `postgres-password` | `postgresql.auth.postgresPassword` |
| `admin-password` | `clickhouse.auth.password` |
| `valkey-password` | `valkey.auth.password` |

Le chiavi che tieni in tuoi Secret, indicati dai valori `existingSecret` o `externalSecrets`, restano lì: crea quei Secret anche sul nuovo cluster. `values.yaml` ora contiene le tue chiavi: tienilo al sicuro quanto loro.

### Installare la stessa versione sul nuovo cluster

`helm list -n $NAMESPACE` sul vecchio cluster mostra il chart eseguito dalla release, come `oneuptime-18.4.0`. Installa quella versione sul nuovo cluster, con i pod di OneUptime per ora disattivati:

```bash
VERSION=18.4.0
helm repo add oneuptime https://helm-chart.oneuptime.com/
helm install $RELEASE oneuptime/oneuptime -n $NAMESPACE --create-namespace --version $VERSION \
  -f values.yaml --set deployment.disableDeployments=true
```

### Fermare il vecchio cluster e farne il backup

Sul vecchio cluster, ferma i pod di OneUptime, lasciando in funzione i suoi database:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION \
  --reset-then-reuse-values --set deployment.disableDeployments=true
```

Fai il dump di PostgreSQL nel suo pod, copia il dump fuori, e controlla che la copia sia identica:

```bash
DUMP=oneuptime-move.dump
POD=$RELEASE-postgresql-0
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  pg_dump -U postgres -d oneuptimedb -Fc -f /var/lib/postgresql/data/$DUMP
kubectl cp --retries=5 -c postgresql $NAMESPACE/$POD:/var/lib/postgresql/data/$DUMP ./$DUMP
kubectl exec -n $NAMESPACE $POD -c postgresql -- sha256sum /var/lib/postgresql/data/$DUMP
sha256sum ./$DUMP
```

Poi fai fare a ClickHouse il proprio backup, e copialo fuori:

```bash
CLICKHOUSE_POD=$RELEASE-clickhouse-shard0-0
echo "BACKUP DATABASE oneuptime TO File('move')" | kubectl exec -i -n $NAMESPACE $CLICKHOUSE_POD -c clickhouse -- \
  sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl cp --retries=5 -c clickhouse $NAMESPACE/$CLICKHOUSE_POD:/var/lib/clickhouse/backups/move ./move-clickhouse
```

Il `BACKUP` stampa il suo id e `BACKUP_CREATED`. Per lasciare indietro la tua telemetria, saltalo.

### Ripristinare sul nuovo cluster

Sul nuovo cluster, ripristina PostgreSQL e ClickHouse con i comandi di [Ripristinare PostgreSQL su Kubernetes](#ripristinare-postgresql-su-kubernetes) e [Ripristinare ClickHouse su Kubernetes](#ripristinare-clickhouse-su-kubernetes), con `DUMP=oneuptime-move.dump`.

### Avviare OneUptime sul nuovo cluster

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```

Controllalo come in [Avviare OneUptime su Kubernetes](#avviare-oneuptime-su-kubernetes).

### Puntare il DNS al nuovo cluster

Punta il record DNS di `HOST` all'ingress del nuovo cluster. Le sonde hanno le loro vecchie chiavi, quindi sono quelle del vecchio cluster, monitor compresi. Tieni ferma la vecchia release, con i suoi volumi, finché il nuovo cluster non ha funzionato come ti aspetti per qualche giorno.
:::

## Su un PostgreSQL gestito

Trasferisci il PostgreSQL di OneUptime su uno gestito dal tuo provider cloud, come Amazon RDS, Google Cloud SQL o Azure Database for PostgreSQL. OneUptime, ClickHouse e le chiavi restano dove sono.

:::steps
### Creare il database

Crea un utente per OneUptime sul PostgreSQL gestito, e un database di sua proprietà. L'utente deve poter creare anche database: `npm run restore` ripristina in un nuovo database, poi lo rinomina.

```sql
CREATE USER oneuptime WITH PASSWORD '<password>' CREATEDB;
CREATE DATABASE oneuptimedb OWNER oneuptime;
```

Su Docker Compose, usa la versione principale che esegue la tua installazione, `POSTGRES_VERSION` in `config.env` (17 su una nuova installazione, 15 quando non è impostata): `npm run backup` fa il dump con il `pg_dump` di quella versione, che non può fare il dump di un server più recente.

### Fermare OneUptime e fare il backup di PostgreSQL

:::tabs
@tab Docker Compose
```bash
npm stop
sh Scripts/Install/WithConfig.sh docker compose up -d --wait postgres
npm run backup
```
@tab Kubernetes
Ferma i pod di OneUptime e fai il dump di PostgreSQL nel suo pod, come fa [Fermare il vecchio cluster e farne il backup](#fermare-il-vecchio-cluster-e-farne-il-backup), senza copiare il dump fuori. `VERSION` è la versione del chart eseguita dalla release, che mostra `helm list -n $NAMESPACE`.
:::

### Puntare OneUptime al PostgreSQL gestito

:::tabs
@tab Docker Compose
Imposta queste in `config.env`, con l'indirizzo del tuo database. Le impostazioni `DATABASE_BACKUP_*` tengono su di esso il backup notturno, e le impostazioni `DATABASE_RESTORE_*` indicano dove ripristina il passaggio successivo:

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

Quando il tuo provider chiede TLS, imposta `DATABASE_SSL_ENABLED=true` e `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, perché OneUptime verifichi il certificato del database. Metti la CA che l'ha firmato in `DATABASE_SSL_CA`, a meno che non l'abbia firmato una CA pubblica, come per Azure Database for PostgreSQL: Amazon RDS e Google Cloud SQL hanno la propria ([la CA che serve a ogni provider](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Imposta `DATABASE_SSL_CERT` e `DATABASE_SSL_KEY` solo quando chiede un certificato client.
@tab Kubernetes
Disattiva il PostgreSQL del chart, e indica il tuo, nel `values.yaml` con cui gira la release:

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

Quando il tuo provider chiede TLS, imposta `externalPostgres.ssl.enabled: true` e `externalPostgres.ssl.verify: true`, perché OneUptime verifichi il certificato del database, con la CA che l'ha firmato in `externalPostgres.ssl.ca`, a meno che non l'abbia firmato una CA pubblica ([la CA che serve a ogni provider](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/databases.md#tls-to-a-database-of-yours)). Imposta `externalPostgres.ssl.cert` e `externalPostgres.ssl.key` solo quando chiede un certificato client.
:::

### Ripristinare nel PostgreSQL gestito

:::tabs
@tab Docker Compose
```bash
npm run restore -- --no-safety-backup
npm start
```
Il ripristino prende il backup più recente, quello che hai appena fatto, in un nuovo database sul PostgreSQL gestito, e lo mette al posto di quello vuoto. `npm start` avvia poi OneUptime su di esso.
@tab Kubernetes
Ripristina il dump dal pod di PostgreSQL nel PostgreSQL gestito, che il pod deve poter raggiungere:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- env PGPASSWORD='<password>' \
  pg_restore -h oneuptime.abc123.eu-west-1.rds.amazonaws.com -U oneuptime -d oneuptimedb \
    --no-owner --no-acl --no-comments --no-publications --no-subscriptions \
    --no-security-labels --exit-on-error /var/lib/postgresql/data/$DUMP
```

Poi avvia OneUptime con i nuovi valori:

```bash
helm upgrade $RELEASE oneuptime/oneuptime -n $NAMESPACE --version $VERSION -f values.yaml
```
:::

### Controllare OneUptime sul PostgreSQL gestito

Accedi, trova i tuoi monitor e apri **Integrità di OneUptime** nell'Admin Dashboard. I dati del PostgreSQL incluso restano dov'erano: su Docker Compose nel volume `postgres`, su cui il container `postgres` continua a girare, e su Kubernetes nel `PersistentVolumeClaim` di `$RELEASE-postgresql`. Eliminali quando OneUptime ha funzionato su quello gestito come ti aspetti per qualche giorno.
:::

## Impostazioni e valori del chart

`npm run export-helm-values` dà al chart un valore per ogni impostazione di `config.env` che ne ha uno, e nomina le altre. Quelle di cui un trasferimento ha più bisogno:

| `config.env` | Il valore del chart |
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
| `APP_TAG` dell'Enterprise Edition, o `IS_ENTERPRISE_EDITION` | `image.type: enterprise-edition` |
| `PROVISION_SSL`, `LETS_ENCRYPT_NOTIFICATION_EMAIL`, `LETS_ENCRYPT_ACCOUNT_KEY` | `ssl.provision`, `letsEncrypt.email`, `letsEncrypt.accountKey` |
| `GLOBAL_EMAIL_*` | `email.*` |
| `GLOBAL_TWILIO_*` | `twilio.*` |
| Un'impostazione che OneUptime legge e per cui il chart non ha un valore, come `HSTS_MAX_AGE_SECONDS` | `extraEnv` |

Con `DATABASE_HOST`, `CLICKHOUSE_HOST` o `VALKEY_HOST` che indicano un tuo server, quello del chart viene disattivato: `postgresql.enabled`, `clickhouse.enabled` o `valkey.enabled` è `false`. La versione del chart sceglie le immagini, quindi la versione di `APP_TAG` è la `--version` che installi.

## Risoluzione dei problemi

:::details RESTORE dice che una tabella contiene già dei dati
OneUptime si è avviato sul nuovo ClickHouse prima del ripristino, e vi ha scritto. Ferma di nuovo OneUptime, lasciando in funzione i database, poi elimina il database ClickHouse della nuova installazione, che non contiene ancora nulla di tuo, e ripristina di nuovo. Su Docker Compose:

```bash
echo "DROP DATABASE oneuptime ON CLUSTER 'oneuptime' SYNC" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T clickhouse clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Su Kubernetes, invia la stessa riga a `clickhouse-client` nel pod di ClickHouse, come fa il ripristino.
:::

:::details RESTORE dice Permission denied
La copia del backup appartiene all'utente che l'ha copiata, e ClickHouse non può leggerla. Esegui di nuovo la riga `chown` del ripristino, poi il ripristino.
:::

:::details Il backup dice che il backup File esiste già
Un tentativo precedente ha lasciato il suo backup nel volume di ClickHouse. Eliminalo, poi fai di nuovo il backup. Su Docker Compose:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse rm -rf /var/lib/clickhouse/backups/move
```

Su Kubernetes, esegui `rm -rf /var/lib/clickhouse/backups/move` nel pod di ClickHouse.
:::

:::details pg_restore si ferma perché qualcosa esiste già
OneUptime si è avviato sul database del chart prima del ripristino, e ha creato le sue tabelle. Sulla nuova installazione, dove il database non contiene ancora nulla di tuo, eliminalo, crealo di nuovo e ripristina di nuovo:

```bash
kubectl exec -n $NAMESPACE $POD -c postgresql -- \
  psql -U postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE "oneuptimedb"' -c 'CREATE DATABASE "oneuptimedb"'
```
:::

:::details OneUptime non si avvia: ENCRYPTION_SECRET non è la chiave
La nuova installazione ha un `ENCRYPTION_SECRET` diverso da quello con cui sono stati cifrati i tuoi dati. Imposta quello vecchio, come dice [Quando ENCRYPTION_SECRET non corrisponde al database](/docs/self-hosted/secrets#quando-encryption_secret-non-corrisponde-al-database), e avvia di nuovo OneUptime.
:::

## Passaggi successivi

:::cards
- [Backup](/docs/installation/backups): I backup pianificati dell'Enterprise Edition, che trasferiscono anche un'installazione.
- [Kubernetes e Helm](/docs/installation/kubernetes): Eseguire OneUptime sul tuo cluster.
- [Segreti](/docs/self-hosted/secrets): Ogni chiave di un'installazione, e cosa si rompe cambiandola.
:::
