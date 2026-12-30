# Integrità di OneUptime

OneUptime controlla sé stesso ogni 5 minuti: i suoi database, i suoi job in background, le sue sonde, il suo indirizzo e le sue impostazioni. Ciò che richiede attenzione è elencato in cima a **Integrità di OneUptime** nell'Admin Dashboard, dal più grave. Sul server, `npm run doctor` su Docker Compose, `docker compose -f compose.quickstart.yml run --rm doctor` sull'avvio rapido autonomo, e `helm test` e `diagnose.sh` su Kubernetes, stampano gli stessi risultati. Ogni risultato rimanda alla sua sezione in questa pagina, o alla guida che lo tratta per intero.

:::cards
- [Prima di iniziare](#prima-di-iniziare): Dove sono elencati i risultati, e i comandi che usa questa pagina.
- [Archivi di dati che non rispondono](#archivi-di-dati-che-non-rispondono): PostgreSQL, ClickHouse e Valkey.
- [Stato di PostgreSQL](#stato-di-postgresql): Le connessioni, il pool di OneUptime, le attese di lock, le transazioni lunghe, il rigonfiamento delle tabelle, l'età degli ID di transazione, il disco e gli slot di replica, la replica di lettura, un pooler e il certificato TLS di PostgreSQL.
- [Stato di Valkey](#stato-di-valkey): Il suo criterio di rimozione, la memoria, le connessioni e il salvataggio su disco.
- [Stato di ClickHouse](#stato-di-clickhouse): Inserimenti rifiutati, mutazioni, parti, il suo disco e il suo schema.
- [Telemetria e orologi](#telemetria-e-orologi): Telemetria rifiutata, e orologi non allineati.
- [Sonde](#sonde): Il batching, i ping, il browser sintetico e le repliche.
- [Indirizzo e certificati](#indirizzo-e-certificati): Gli indirizzi dei visitatori, gli aggiornamenti in tempo reale, il proxy davanti a OneUptime, TLS e la tua autorità di certificazione.
- [Impostazioni, licenza e messaggistica](#impostazioni-licenza-e-messaggistica): Le variabili d'ambiente, le migrazioni all'avvio, l'autenticazione a due fattori degli amministratori principali, la licenza Enterprise, i canali di messaggistica e personalizzati, e Slack e Microsoft Teams.
- [Visto dall'host e dal cluster](#visto-dallhost-e-dal-cluster): Ciò che il doctor pianificato ha trovato sul server o nel cluster, e quando i suoi rapporti si fermano.
- [Controlli che non è stato possibile eseguire](#controlli-che-non-è-stato-possibile-eseguire): Quando OneUptime non è riuscito a leggere ciò che controlla.
- [Risultati con una guida tutta loro](#risultati-con-una-guida-tutta-loro): Le migrazioni e gli aggiornamenti, i job in background e pianificati, i processi e le release, gli inserimenti rifiutati e la conservazione di ClickHouse, i segreti, l'heartbeat, la rete, i callback di Twilio e gli aggiornamenti.
:::

## Prima di iniziare

I comandi per Docker Compose si eseguono sul server, nella cartella in cui è stato installato OneUptime. I comandi per Kubernetes usano il nome di release `my-oneuptime`, come in [Kubernetes e Helm](/docs/installation/kubernetes): metti il tuo al suo posto, e aggiungi `-n <namespace>` a ciascuno quando OneUptime non gira nel namespace corrente di kubectl. Raggiungono il PostgreSQL, il ClickHouse e il Valkey forniti con OneUptime. Se usi i tuoi, esegui le stesse query con il tuo client.

:::tabs
@tab Docker Compose
```bash
# What OneUptime says is wrong, with each fix
npm run doctor

# The containers, and the last lines of one's log
npm run ps
npm run logs -- app
```
@tab Avvio rapido autonomo
```bash
# What OneUptime says is wrong, with each fix
docker compose -f compose.quickstart.yml run --rm doctor

# The containers, and the last lines of one's log
docker compose -f compose.quickstart.yml ps
docker compose -f compose.quickstart.yml logs --tail=200 app
```

Eseguili accanto a `compose.quickstart.yml`. Il doctor gira sull'immagine di OneUptime stessa, quindi non gli servono né il repository né Node.js: vedi [Avvio rapido autonomo](/docs/installation/docker-compose#avvio-rapido-autonomo-senza-clonazione-senza-nodejs).
@tab Kubernetes
```bash
# What OneUptime says is wrong, with each fix
helm test my-oneuptime --logs

# The pods, and the last lines of one's log
kubectl get pods
kubectl logs deploy/my-oneuptime-app --tail=200
```

`diagnose.sh` stampa lo stesso, e controlla anche i pod, i volumi e l'ingress: vedi [Risoluzione dei problemi](/docs/installation/kubernetes#risoluzione-dei-problemi).
:::

## Archivi di dati che non rispondono

### PostgreSQL non risponde

PostgreSQL contiene progetti, monitor, incidenti, pagine di stato e utenti. Finché non risponde, OneUptime non può leggere né salvare nulla. Le cause abituali, dalla più probabile: il suo container o pod si è fermato o continua a riavviarsi, il suo disco è pieno, la password con cui OneUptime si connette non è quella di PostgreSQL, ha esaurito la memoria, oppure ogni connessione è occupata.

Quando il risultato dice che il disco di PostgreSQL è pieno, vedi [Disco di PostgreSQL](#disco-di-postgresql). Quando dice che il pool di OneUptime è pieno mentre PostgreSQL risponde, PostgreSQL è in esecuzione: vedi [Pool di connessioni PostgreSQL](#pool-di-connessioni-postgresql).

:::tabs
@tab Docker Compose
Verifica se è in esecuzione, e leggi perché si è fermato:

```bash
npm run ps
npm run logs -- postgres
df -h
```

Disco pieno: libera spazio sul server, poi esegui `npm start`. `password authentication failed` nel log: riporta `DATABASE_PASSWORD` in `config.env` alla password con cui è stato creato PostgreSQL, poi esegui `npm start`. Altrimenti esegui `npm start` per riavviarlo.
@tab Kubernetes
Verifica se è in esecuzione, e leggi perché si è fermato:

```bash
kubectl get pod my-oneuptime-postgresql-0
kubectl describe pod my-oneuptime-postgresql-0
kubectl logs my-oneuptime-postgresql-0 -c postgresql --previous --tail=200
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
```

`OOMKilled` in `kubectl describe`: aumenta `postgresql.primary.resources.limits.memory` nei tuoi valori Helm. Disco pieno: aumenta `postgresql.primary.persistence.size`. Poi esegui `helm upgrade`. Con un tuo PostgreSQL (`externalPostgres`), controlla che sia in esecuzione e che questo cluster riesca a raggiungerlo.
:::

### ClickHouse non risponde

ClickHouse contiene log, metriche, trace e risultati dei monitor. Finché non risponde, nessuno di questi viene salvato. I monitor di log, metriche e trace lo aspettano. Tutti gli altri monitor, gli incidenti e gli avvisi di reperibilità continuano. OneUptime si avvia anche senza, e lo usa non appena risponde. Le cause abituali: il suo container o pod si è fermato, il suo disco è pieno, oppure ha esaurito la memoria.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- clickhouse
df -h
```

Disco pieno: libera spazio sul server, e attiva la pulizia automatica nella pagina **ClickHouse** di Integrità di OneUptime, poi esegui `npm start`.
@tab Kubernetes
```bash
kubectl get pod my-oneuptime-clickhouse-shard0-0
kubectl describe pod my-oneuptime-clickhouse-shard0-0
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --previous --tail=200
```

`OOMKilled` in `kubectl describe`: aumenta `clickhouse.resources.limits.memory`. Disco pieno: aumenta `clickhouse.persistence.size`. Poi esegui `helm upgrade`.
:::

### Valkey non risponde

Valkey contiene la cache di OneUptime, i contatori dei suoi limiti di frequenza e i suoi lock, e trasporta gli aggiornamenti in tempo reale. Finché non risponde, gli aggiornamenti in tempo reale si fermano e nessuno può accedere, perché i tentativi non si possono contare. I monitor, gli avvisi di reperibilità e gli altri job in background continuano. OneUptime si avvia anche senza, e lo usa non appena risponde. Le cause abituali: il suo container o pod si è fermato, ha esaurito la memoria, oppure la password con cui OneUptime si connette non è quella di Valkey.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- valkey
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli PING'
```

L'ultimo comando risponde `PONG` quando Valkey funziona. Esegui `npm start` per riavviarlo. Con un tuo Valkey, controlla che `VALKEY_HOST` in `config.env` lo indichi e che il server possa raggiungerlo.
@tab Kubernetes
```bash
kubectl get pods my-oneuptime-valkey-0
kubectl logs my-oneuptime-valkey-0 -c valkey --previous --tail=200
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli PING
```

`OOMKilled` in `kubectl describe pod`: aumenta `valkey.master.resources.limits.memory`, poi esegui `helm upgrade`.
:::

## Stato di PostgreSQL

### Connessioni PostgreSQL

PostgreSQL è vicino a `max_connections`. Quando ogni connessione è occupata, rifiuta le nuove, e le richieste e i job in background falliscono.

Integrità di OneUptime conta ogni connessione rispetto a quelle che il ruolo di OneUptime può aprire, e giudica il conteggio con un'unica regola nelle sue rilevazioni, in **Integrità > Capacità** e nelle sue email, e nelle notifiche di interruzione. Dall'80% merita un'occhiata: Capacità dice che è vicino al suo limite e invia un'email agli amministratori principali. Dal 90% è qualcosa da correggere: l'email di Capacità è contrassegnata come critica, e parte una notifica di interruzione. La notifica dice che è finita quando il conteggio torna sotto l'80%.

:::tabs
@tab Docker Compose
Guarda chi tiene le connessioni:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Usa PgBouncer: avvia il profilo `pgbouncer` di `docker-compose.scale.yml`, con `DATABASE_HOST=pgbouncer` e `DATABASE_PORT=6432` in `config.env`. Oppure aumenta `POSTGRES_MAX_CONNECTIONS` in `config.env`. Poi esegui `npm start`.
@tab Kubernetes
Guarda chi tiene le connessioni:

```bash
echo "SELECT usename, application_name, state, count(*) FROM pg_stat_activity GROUP BY 1, 2, 3 ORDER BY 4 DESC; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Imposta `pgbouncer.enabled: true` nei tuoi valori Helm. Oppure aumenta `max_connections` di PostgreSQL e abbassa `deployment.databaseMaxOpenConnections`, le connessioni che apre ogni pod. Poi esegui `helm upgrade`.
:::

### Pool di connessioni PostgreSQL

Ogni processo di OneUptime apre al massimo un certo numero di connessioni a PostgreSQL, il suo pool: 50 per impostazione predefinita. Il pool era pieno all'inizio e alla fine del controllo, e le query hanno atteso una connessione. Una query che attende troppo fallisce. La causa abituale sono query lente o bloccate che tengono le loro connessioni: **Attese di blocco PostgreSQL** e **Transazioni lunghe di PostgreSQL** indicano le sessioni che le bloccano, quindi sistema prima quelle. Quando le query di un processo attendono fino a fallire, il suo risultato **PostgreSQL** dice che il pool è pieno mentre PostgreSQL risponde, e questa correzione vale anche per esso.

:::tabs
@tab Docker Compose
Guarda quali container tengono connessioni, in quale stato, e le query in esecuzione da più tempo:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Se OneUptime ha bisogno di più connessioni, imposta `DATABASE_MAX_OPEN_CONNECTIONS` in `config.env` oltre 50, il suo valore predefinito, tenendo il pool di tutti i container entro `max_connections` di PostgreSQL (`POSTGRES_MAX_CONNECTIONS`). Poi esegui `npm start`.
@tab Kubernetes
Guarda quali pod tengono connessioni, in quale stato, e le query in esecuzione da più tempo:

```bash
echo "SELECT client_addr, state, count(*) FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1, 2 ORDER BY 3 DESC; SELECT pid, client_addr, now() - query_start AS running_for, left(query, 100) FROM pg_stat_activity WHERE datname = current_database() AND state <> 'idle' ORDER BY 3 DESC LIMIT 10; SHOW max_connections;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Se OneUptime ha bisogno di più connessioni, aumenta `deployment.databaseMaxOpenConnections` nei tuoi valori Helm, o il `databaseMaxOpenConnections` di un singolo componente, tenendo il pool di tutti i pod entro `max_connections` di PostgreSQL. Poi esegui `helm upgrade`.
:::

### Attese di blocco PostgreSQL

Alcune query attendono lock tenuti da altre query. Le richieste e i job in background che hanno bisogno delle stesse righe attendono con loro. La causa abituale è una transazione lunga, o una query lasciata in esecuzione da un processo che si è fermato.

La pagina **PostgreSQL** di Integrità di OneUptime le elenca sotto **Attese di lock**, in ogni edizione: ogni query che attende, la query che tiene il suo lock, e le istruzioni che terminano quest'ultima. Eseguile con `psql`, come sotto: la prima annulla la query, e la seconda chiude la sua connessione, il che termina anche una transazione rimasta aperta.

:::tabs
@tab Docker Compose
Elenca ogni query in attesa, la query che la blocca, e da quanto tempo attende:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Termina la query che blocca con il suo `blocking_pid`, prima con delicatezza:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Elenca ogni query in attesa, la query che la blocca, e da quanto tempo attende:

```bash
echo "SELECT w.pid AS waiting_pid, now() - w.query_start AS waiting_for, b.pid AS blocking_pid, b.state AS blocking_state, left(b.query, 200) AS blocking_query FROM pg_stat_activity w JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid)) ORDER BY 2 DESC;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Termina la query che blocca con il suo `blocking_pid`, prima con delicatezza:

```bash
echo "SELECT pg_cancel_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "SELECT pg_terminate_backend(<blocking_pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### Transazioni lunghe di PostgreSQL

Una transazione è aperta da più di un'ora, quindi il vacuum non può rimuovere le righe che essa potrebbe ancora vedere: le tabelle e i loro indici crescono, e le query rallentano. Le sessioni di OneUptime stesso non possono tenerne una aperta così a lungo. Un altro client del suo database sì: un `psql` lasciato aperto dopo `BEGIN`, un lungo `pg_dump`, uno strumento di reportistica, una transazione preparata di cui nessuno ha fatto il commit, o uno slot di replica il cui standby o consumer è rimasto indietro. Il risultato indica quale: la sessione, con il suo ID di processo; la transazione preparata, con il suo gid; o lo slot di replica. Oltre le 6 ore, o quando trattiene il vacuum di più di 100 milioni di ID di transazione, è qualcosa da sistemare. Lascia finire un backup o un ripristino a meno che non sia bloccato, e non terminare mai una sessione che esegue una migrazione di OneUptime: una migrazione interrotta a metà ricomincia da capo al prossimo avvio.

:::tabs
@tab Docker Compose
Elenca le transazioni aperte da più tempo, e le transazioni preparate:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Termina la sessione indicata dal risultato con il suo ID di processo, il che annulla la sua transazione. Fai il commit o il rollback di una transazione preparata con il suo gid, come farebbe l'applicazione che l'ha preparata:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Elimina uno slot di replica il cui standby o consumer non c'è più, come mostra [Slot di replica PostgreSQL](#slot-di-replica-postgresql).
@tab Kubernetes
Elenca le transazioni aperte da più tempo, e le transazioni preparate:

```bash
echo "SELECT pid, now() - xact_start AS open_for, usename, application_name, client_addr, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SELECT gid, prepared, owner FROM pg_prepared_xacts;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Termina la sessione indicata dal risultato con il suo ID di processo, il che annulla la sua transazione. Fai il commit o il rollback di una transazione preparata con il suo gid, come farebbe l'applicazione che l'ha preparata:

```bash
echo "SELECT pg_terminate_backend(<pid>);" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
echo "ROLLBACK PREPARED '<gid>';" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Elimina uno slot di replica il cui standby o consumer non c'è più, come mostra [Slot di replica PostgreSQL](#slot-di-replica-postgresql).
:::

### Rigonfiamento delle tabelle PostgreSQL

Una tabella contiene più di un milione di righe morte, oltre un quinto delle sue righe vive, e il vacuum non la pulisce da un giorno. Le righe morte sono ciò che aggiornamenti ed eliminazioni lasciano dietro di sé finché il vacuum non le rimuove: fino ad allora, la tabella e i suoi indici crescono, e le query che la leggono rallentano. Quando qualcosa trattiene il vacuum, il risultato lo indica: termina prima quello, come mostra [Transazioni lunghe di PostgreSQL](#transazioni-lunghe-di-postgresql), poiché il vacuum non può rimuovere una riga ancora trattenuta.

:::tabs
@tab Docker Compose
Guarda le tabelle con più righe morte, quando ciascuna ha avuto l'ultimo vacuum, e se l'autovacuum è attivo:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Esegui il vacuum della tabella indicata dal risultato:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Se succede di nuovo, controlla che l'autovacuum sia attivo, per PostgreSQL e per quella tabella.
@tab Kubernetes
Guarda le tabelle con più righe morte, quando ciascuna ha avuto l'ultimo vacuum, e se l'autovacuum è attivo:

```bash
echo "SELECT relname, n_dead_tup, n_live_tup, last_autovacuum, last_vacuum FROM pg_stat_user_tables ORDER BY n_dead_tup DESC LIMIT 10; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Esegui il vacuum della tabella indicata dal risultato:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Se succede di nuovo, controlla che l'autovacuum sia attivo, per PostgreSQL e per quella tabella.
:::

### Età ID transazione PostgreSQL

PostgreSQL numera le transazioni, e deve congelare le righe vecchie prima che i numeri si esauriscano. Quando l'autovacuum non riesce a stare al passo, l'ID di transazione più vecchio cresce verso il limite, dove PostgreSQL smette di accettare scritture per proteggere i dati. Le cause abituali: l'autovacuum è disattivato o troppo lento, oppure una transazione rimasta aperta a lungo gli impedisce di congelare le righe.

:::tabs
@tab Docker Compose
Guarda l'età di ogni database, le tabelle più vecchie, e le transazioni che restano aperte:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Termina una transazione aperta da ore con `pg_terminate_backend(<pid>)`, e congela le tabelle più vecchie:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Guarda l'età di ogni database, le tabelle più vecchie, e le transazioni che restano aperte:

```bash
echo "SELECT datname, age(datfrozenxid) FROM pg_database ORDER BY 2 DESC; SELECT relname, age(relfrozenxid) FROM pg_class WHERE relkind = 'r' ORDER BY 2 DESC LIMIT 10; SELECT pid, now() - xact_start AS open_for, state, left(query, 100) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY 2 DESC LIMIT 5; SHOW autovacuum;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Termina una transazione aperta da ore con `pg_terminate_backend(<pid>)`, e congela le tabelle più vecchie:

```bash
echo 'VACUUM (FREEZE, VERBOSE) "<table>";' | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
:::

### Disco di PostgreSQL

Il volume di PostgreSQL si sta riempiendo, oppure PostgreSQL ha rifiutato una scrittura perché il suo disco è pieno. Ogni incidente, avviso, cambio di stato di un monitor ed evento di reperibilità viene salvato in PostgreSQL. Quando il suo disco è pieno, rifiuta ogni scrittura, e si ferma quando non riesce più a scrivere il suo WAL: OneUptime si ferma con lui. OneUptime conta ogni database e il WAL rispetto alla dimensione del volume: merita un'occhiata dall'80% di utilizzo, è qualcosa da sistemare dal 90%. **Integrità > Capacità** invia un'email anche agli amministratori principali. Una scrittura rifiutata viene segnalata per 10 minuti dopo l'ultima, su qualsiasi installazione. Quando uno slot di replica che nessuno usa trattiene WAL sul volume, il risultato lo indica: vedi [Slot di replica PostgreSQL](#slot-di-replica-postgresql).

:::tabs
@tab Docker Compose
Il PostgreSQL incluso conserva i suoi dati nel volume `postgres`, sul disco del server stesso, che il risultato **Disco ClickHouse** sorveglia già. Guarda quanto è pieno il disco, e cosa occupa lo spazio:

```bash
df -h
echo "SELECT datname, pg_size_pretty(pg_database_size(datname)) FROM pg_database ORDER BY pg_database_size(datname) DESC; SELECT pg_size_pretty(sum(size)) AS wal FROM pg_ls_waldir();" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Libera spazio sul disco del server, o ingrandiscilo. Quando PostgreSQL ha un disco tutto suo, imposta `POSTGRES_VOLUME_SIZE_BYTES` in `config.env` sulla sua dimensione (`500G`, `500Gi`, o byte) ed esegui `npm start`, così OneUptime può dire quanto è pieno. Impostalo di nuovo quando ingrandisci il disco.
@tab Kubernetes
Il chart comunica a OneUptime la dimensione del volume di PostgreSQL: `postgresql.primary.persistence.size` (25Gi per impostazione predefinita), o `postgresOperator.cnpg.persistence.size` con CloudNativePG. Per un PostgreSQL tuo, imposta `externalPostgres.volumeSize` sulla dimensione del suo disco. Guarda quanto è pieno il volume, e se la sua StorageClass può ingrandirlo:

```bash
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- df -h /var/lib/postgresql/data
kubectl get storageclass -o custom-columns=NAME:.metadata.name,EXPANSION:.allowVolumeExpansion
```

Aumenta la dimensione nei tuoi valori Helm ed esegui `helm upgrade`: il volume cresce sul posto quando la sua StorageClass consente l'espansione dei volumi. Ingrandisci il disco del tuo PostgreSQL dove gira, poi imposta `externalPostgres.volumeSize` sulla sua nuova dimensione.

Uno storage come `local-path`, che usa k3s, `hostPath` o NFS non limita un volume alla sua dimensione: il `df` qui sopra mostra allora il disco che c'è sotto, con più spazio di quanto ne conti il risultato. Indica a OneUptime la dimensione di quel disco con `extraEnv` nei tuoi valori Helm, esegui `helm upgrade`, e impostala di nuovo quando ingrandisci il disco:

```yaml title="values.yaml"
extraEnv:
  - name: POSTGRES_VOLUME_SIZE_BYTES
    value: 2Ti
```

Quando anche ClickHouse conserva i suoi dati su quel disco, il risultato **Disco ClickHouse** sorveglia il disco intero.
:::

### Slot di replica PostgreSQL

Uno slot di replica conserva ogni segmento WAL che il suo standby o consumer non ha ancora ricevuto. Quando niente usa più lo slot, come uno standby che è stato rimosso o uno strumento di backup o di change data capture che si è fermato, li conserva per sempre, e il disco di PostgreSQL si riempie. Il risultato indica uno slot che niente usa e che conserva più di 1 GB di WAL, e lo considera qualcosa da sistemare oltre i 10 GB o un quinto del volume. Eliminalo solo quando niente ne ha più bisogno. Se uno standby o uno strumento ne ha ancora bisogno, rimettilo in funzione perché recuperi il ritardo.

:::tabs
@tab Docker Compose
Elenca gli slot, se qualcosa usa ciascuno, e il WAL che ciascuno conserva:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Elimina lo slot indicato dal risultato:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```
@tab Kubernetes
Elenca gli slot, se qualcosa usa ciascuno, e il WAL che ciascuno conserva:

```bash
echo "SELECT slot_name, slot_type, active, pg_size_pretty(pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn)) AS retained FROM pg_replication_slots ORDER BY pg_wal_lsn_diff(pg_current_wal_lsn(), restart_lsn) DESC NULLS LAST;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Elimina lo slot indicato dal risultato:

```bash
echo "SELECT pg_drop_replication_slot('<slot>');" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Con un tuo PostgreSQL, esegui le stesse istruzioni con il tuo client.
:::

### Replica di lettura PostgreSQL

OneUptime invia le query di sola lettura a una replica di lettura, e la replica non risponde, quindi vanno invece al primario. Non si perde nulla, ma il primario fa tutto il lavoro.

:::tabs
@tab Docker Compose
`DATABASE_READ_REPLICA_HOST` e `DATABASE_READ_REPLICA_PORT` in `config.env` indicano la replica. Guarda quali sono, e perché l'app non è riuscita a raggiungerla:

```bash
grep -E '^DATABASE_READ_REPLICA_(HOST|PORT)=' config.env
npm run logs -- app | grep -i replica
```

Avvia la replica, o correggi il suo indirizzo, poi esegui `npm start`. Per smettere di usarla, svuota `DATABASE_READ_REPLICA_HOST` ed esegui `npm start`.
@tab Kubernetes
Con CloudNativePG, il chart indirizza OneUptime al suo Service di sola lettura quando `postgresOperator.cnpg.instances` è maggiore di 1. Con un tuo PostgreSQL, `externalPostgres.readReplica.host` e `externalPostgres.readReplica.port` indicano la replica. Verifica se le repliche sono in esecuzione:

```bash
kubectl get pods -l cnpg.io/cluster
kubectl logs deploy/my-oneuptime-app --tail=200 | grep -i replica
```

Avvia la replica, o correggi il suo indirizzo, poi esegui `helm upgrade`. Per smettere di usarla, imposta `postgresOperator.cnpg.readReplica.enabled: false`, o svuota `externalPostgres.readReplica.host`.
:::

### Impostazioni di sessione PostgreSQL

Con `DATABASE_LOCK_TIMEOUT_MS` e `DATABASE_DISABLE_JIT` impostati, OneUptime chiede a PostgreSQL `lock_timeout` e `jit=off` quando si connette. Un pooler di connessioni davanti a PostgreSQL, come un tuo PgBouncer, li ha scartati, quindi una query può attendere un lock all'infinito.

:::tabs
@tab Docker Compose
Connettiti tramite il tuo pooler con il tuo client ed esegui `SHOW lock_timeout; SHOW jit;` per vedere cosa ottiene una sessione. Impostali sul database, così ogni sessione li ha qualunque cosa scarti il pooler:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | sh Scripts/Install/WithConfig.sh docker compose exec -T postgres sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Oppure aggiungi `options` a `ignore_startup_parameters` nella configurazione del tuo PgBouncer.
@tab Kubernetes
Il PgBouncer del chart li inoltra già (`pgbouncer.ignoreStartupParameters`), e il suo PostgreSQL include `lock_timeout`. Con un tuo pooler o PostgreSQL, impostali sul database:

```bash
echo "ALTER DATABASE \"<database>\" SET lock_timeout = '3s'; ALTER DATABASE \"<database>\" SET jit = off;" | kubectl exec -i my-oneuptime-postgresql-0 -c postgresql -- sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'
```

Per un PostgreSQL esterno, esegui le stesse istruzioni con il tuo client.
:::

### Certificato TLS di PostgreSQL

OneUptime si connette a PostgreSQL tramite TLS senza verificare il certificato di PostgreSQL. La connessione è cifrata, ma chi riesce a mettersi in mezzo può spacciarsi per il database e leggere ciò che OneUptime gli invia. Quando verifica il certificato, OneUptime si connette solo se la CA che indichi, o in mancanza una CA pubblica, lo ha firmato per l'host a cui si connette.

:::tabs
@tab Docker Compose
Guarda cosa chiede `config.env`:

```bash
grep -E '^DATABASE_SSL_(ENABLED|REJECT_UNAUTHORIZED|CA)=' config.env
```

Imposta `DATABASE_SSL_REJECT_UNAUTHORIZED=true`, metti in `DATABASE_SSL_CA` la CA che ha firmato il certificato di PostgreSQL, a meno che non l'abbia firmato una CA pubblica, ed esegui `npm start`. Quando il certificato non supera la verifica, OneUptime non si connette, e il log dell'app dice perché:

```bash
npm run logs -- app | grep "TLS failed"
```
@tab Kubernetes
Guarda cosa riceve l'app dai tuoi valori:

```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 DATABASE_SSL_REJECT_UNAUTHORIZED
```

Imposta `externalPostgres.ssl.verify: true`, con la CA che ha firmato il certificato di PostgreSQL in `externalPostgres.ssl.ca`, a meno che non l'abbia firmato una CA pubblica, ed esegui `helm upgrade`. Quando il certificato non supera la verifica, OneUptime non si connette, e l'app e il Job migrate scrivono nel log perché:

```bash
kubectl logs deploy/my-oneuptime-app --tail=200 | grep "TLS failed"
```
:::

## Stato di Valkey

### Criterio di rimozione Valkey

Valkey scarta chiavi per fare spazio quando il suo `maxmemory-policy` non è `noeviction`. I lock e i contatori di OneUptime risiedono in Valkey, quindi può scartare un lock o un contatore senza dire nulla.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli CONFIG GET maxmemory-policy'
```

Il Valkey di OneUptime si avvia con `noeviction`. Con un tuo Valkey, imposta `maxmemory-policy noeviction` nella sua configurazione.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli CONFIG GET maxmemory-policy
```

Il Valkey del chart si avvia con `noeviction`: mantienilo se imposti `valkey.commonConfiguration`. Con un tuo Valkey o uno gestito, imposta lì `maxmemory-policy noeviction`.
:::

### Memoria Valkey

Valkey è vicino al suo `maxmemory`, oppure non ne ha. Quando è pieno rifiuta le scritture: nessuno può accedere, e la telemetria viene rifiutata.

Integrità di OneUptime giudica la sua memoria con un'unica regola nelle sue rilevazioni, in **Integrità > Capacità** e nelle sue email, e nelle notifiche di interruzione. Dal 70% di `maxmemory` merita un'occhiata: Capacità dice che è vicina al suo limite e invia un'email agli amministratori principali. Dall'85% è qualcosa da correggere: lì OneUptime rifiuta la telemetria (`TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`: quando lo imposti più basso, è qualcosa da correggere già da quel valore), l'email di Capacità è contrassegnata come critica, e parte una notifica di interruzione. La notifica dice che è finita quando Valkey torna sotto il 70%. Anche un Valkey senza `maxmemory` merita un'occhiata: cresce finché il suo server esaurisce la memoria, e viene allora ucciso.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
```

Aumenta `VALKEY_MAX_MEMORY` in `config.env` (`2gb` se vuoto), poi esegui `npm start`. OneUptime non vi conserva né telemetria né job in background, quindi scopri che cosa lo riempie, per esempio un altro programma che usa lo stesso Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
```

Aumenta `valkey.master.resources.limits.memory` (il `maxmemory` di Valkey ne è una quota), o imposta `valkey.maxmemory`. Poi esegui `helm upgrade`.
:::

### Rimozioni di chiavi Valkey

Valkey ha scartato chiavi per fare spazio, e con esse contatori dei limiti di frequenza, lock o dati in cache. Succede quando il criterio di rimozione non è `noeviction` e la memoria è piena. Sistema entrambi, come in [Criterio di rimozione Valkey](#criterio-di-rimozione-valkey) e [Memoria Valkey](#memoria-valkey).

Valkey conta le chiavi che ha rimosso dal momento in cui si è avviato. Integrità di OneUptime ti dice quante ne ha rimosse negli ultimi 30 minuti, con il conteggio dall'avvio: ogni pochi minuti salva in Valkey una lettura dei contatori di Valkey, e le confronta. Mezz'ora dopo l'ultima rimozione la rilevazione scompare, e con lei la notifica di interruzione, senza riavviare Valkey. Senza una lettura precedente, un conteggio su un Valkey avviato da meno di un'ora conta come recente; uno su un Valkey in esecuzione da più tempo non viene riportato, perché OneUptime non può sapere quando è successo.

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

### Connessioni rifiutate da Valkey

Valkey ha rifiutato connessioni perché ha raggiunto `maxclients`. Conta ogni connessione dell'app e dei worker.

Come per le chiavi rimosse, Integrità di OneUptime ti dice quante ne ha rifiutate negli ultimi 30 minuti, e la rilevazione scompare mezz'ora dopo l'ultima. Da 100 in quel periodo è qualcosa da correggere.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO clients' | grep -E 'connected_clients|maxclients'
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO stats' | grep rejected_connections
```

Esegui meno container `app` e `worker`, o aumenta `maxclients` nella configurazione del tuo Valkey.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO clients | grep -E 'connected_clients|maxclients'
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO stats | grep rejected_connections
```

Abbassa il numero massimo di repliche a cui scalano l'app, il worker e il telemetry writer, o aumenta `maxclients` con `valkey.commonConfiguration`, poi esegui `helm upgrade`.
:::

### Persistenza Valkey

Valkey non è riuscito a scrivere sul suo disco. Finché non ci riesce, può rifiutare ogni scrittura con un errore `MISCONF`. Le cause abituali: un disco pieno, un volume su cui non può scrivere, o un host che non gli permette di fare fork.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep -E 'status|last_bgsave|aof_last'
npm run logs -- valkey
df -h
```

Libera spazio sul server. Se il log dice che il fork è fallito, imposta `vm.overcommit_memory = 1` sull'host con `sysctl`. Poi esegui `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep -E 'status|last_bgsave|aof_last'
kubectl logs my-oneuptime-valkey-0 -c valkey --tail=200
```

Volume pieno: aumenta `valkey.master.persistence.size`, poi esegui `helm upgrade`.
:::

### Valkey riavviato

Valkey si è riavviato nell'ultimo giorno: il suo container o pod è stato riavviato, terminato per la memoria o spostato su un altro nodo, oppure il suo server è stato riavviato. Per impostazione predefinita Valkey non conserva nulla su disco, quindi torna vuoto. Nessun job in coda va perso, perché le code di OneUptime sono in PostgreSQL. Le cache, i contatori dei limiti di frequenza e i lock che Valkey conteneva, OneUptime li ricrea man mano: resta da capire perché si è riavviato.

Valkey può conservare ciò che contiene dopo un riavvio, ma ha un costo: scrive ogni modifica su disco, in un file append-only sincronizzato ogni secondo, che occupa spazio su disco e aggiunge un po' di latenza su un disco lento. Su Kubernetes anche il suo limite di memoria è impostato più basso, per lasciare spazio alla riscrittura del file.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO server' | grep uptime_in_seconds
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO persistence' | grep aof_enabled
npm run logs -- valkey
```

Per conservare ciò che Valkey contiene dopo un riavvio, imposta `VALKEY_APPEND_ONLY=yes` in `config.env`, poi esegui `npm start`. Valkey si riavvia una volta per attivarlo, e quel riavvio non conserva ciò che conteneva.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO server | grep uptime_in_seconds
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO persistence | grep aof_enabled
kubectl describe pod my-oneuptime-valkey-0
```

Per conservare ciò che Valkey contiene dopo un riavvio, imposta `valkey.master.persistence.enabled: true`, su un disco veloce, poi esegui `helm upgrade`. Kubernetes non permette a un aggiornamento di aggiungere un volume allo StatefulSet di Valkey, quindi prima elimina lo StatefulSet lasciando in esecuzione il suo pod: `kubectl delete statefulset my-oneuptime-valkey --cascade=orphan`.
:::

## Stato di ClickHouse

### Contropressione inserimenti ClickHouse

ClickHouse sta rifiutando gli inserimenti, quindi OneUptime trattiene la telemetria e i suoi worker attendono. Le cause abituali: il suo disco è quasi pieno, i merge sono in ritardo ([Parti attive ClickHouse](#parti-attive-clickhouse)), o troppi inserimenti vengono eseguiti contemporaneamente.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```

Libera spazio su disco, poi abbassa `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS` in `config.env` così vengono eseguiti meno inserimenti contemporaneamente, ed esegui `npm start`.
@tab Kubernetes
```bash
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10; SELECT count() AS merges FROM system.merges;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Aumenta `clickhouse.persistence.size` quando il disco è quasi pieno, e abbassa `app.telemetryFanInMaxConcurrentInserts` (e `worker.telemetryFanInMaxConcurrentInserts` con `worker.enabled`) così vengono eseguiti meno inserimenti contemporaneamente. Poi esegui `helm upgrade`.
:::

Nella pagina **ClickHouse** di Integrità di OneUptime, **Capacità di ClickHouse** mostra i dischi e ciò che contiene ogni tabella, e **Mutazioni e merge** mostra i merge in corso e le impostazioni che limitano inserimenti e merge.

### Mutazioni ClickHouse

ClickHouse non è riuscito a eseguire delle mutazioni: le istruzioni `ALTER TABLE ... DELETE` e `UPDATE` usate dalla conservazione e dalla pulizia. Una mutazione fallita viene ritentata, e blocca le mutazioni successive sulla sua tabella.

La pagina **ClickHouse** di Integrità di OneUptime le elenca sotto **Mutazioni e merge**, in ogni edizione: ogni mutazione che ClickHouse non ha finito, perché ciascuna è fallita, e l'istruzione che la termina. Sistema ciò che l'ha fatta fallire, spesso un disco pieno. Per terminarne una che non può riuscire, esegui la sua istruzione con `clickhouse-client`, come sotto.

:::tabs
@tab Docker Compose
Elenca le mutazioni fallite, con il motivo di ciascuna:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Sistema ciò che indica `latest_fail_reason`, spesso un disco pieno. Per fermare una mutazione che non può riuscire, metti tra le virgolette l'istruzione che mostra la pagina:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Elenca le mutazioni fallite, con il motivo di ciascuna:

```bash
echo "SELECT database, table, mutation_id, command, latest_fail_reason FROM system.mutations WHERE is_done = 0 AND latest_fail_reason != '' FORMAT Vertical;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Sistema ciò che indica `latest_fail_reason`, spesso un disco pieno. Per fermare una mutazione che non può riuscire, metti tra le virgolette l'istruzione che mostra la pagina:

```bash
echo "KILL MUTATION WHERE database = '<database>' AND table = '<table>' AND mutation_id = '<mutation_id>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
:::

### Parti attive ClickHouse

Ogni inserimento scrive una parte, e ClickHouse unisce le parti in background. Una partizione con troppe parti attive significa che i merge sono in ritardo; a 300 ClickHouse rifiuta gli inserimenti in essa. Le cause abituali: molti piccoli inserimenti, o un ClickHouse a corto di CPU o di velocità del disco per i suoi merge.

:::tabs
@tab Docker Compose
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime raggruppa già in batch gli inserimenti di telemetria. Rendi i batch più grandi e meno numerosi: imposta `TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS=1` in `config.env`, poi esegui `npm start`. Gli inserimenti vengono allora eseguiti uno dopo l'altro, ciascuno con ciò che è arrivato nel frattempo, e la nuova telemetria compare uno o due secondi più tardi. Dai più CPU al server se i merge restano ancora indietro.
@tab Kubernetes
```bash
echo "SELECT database, table, partition, count() AS parts FROM system.parts WHERE active GROUP BY 1, 2, 3 ORDER BY parts DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

OneUptime raggruppa già in batch gli inserimenti di telemetria. Rendi i batch più grandi e meno numerosi quando un solo pod riceve la telemetria: imposta `app.telemetryFanInMaxConcurrentInserts` su `1` (lo stesso sotto `worker` con `worker.enabled`). Gli inserimenti vengono allora eseguiti uno dopo l'altro, ciascuno con ciò che è arrivato nel frattempo, e la nuova telemetria compare uno o due secondi più tardi. Con più di uno di questi pod, lascialo a `4`: ClickHouse riunisce da sé i loro inserimenti, e un numero più basso può creare più parti. Dai più CPU a ClickHouse con `clickhouse.resources`. Poi esegui `helm upgrade`.
:::

### Disco ClickHouse

Il disco di ClickHouse si sta riempiendo. Quando è pieno, ClickHouse smette di salvare la telemetria.

:::tabs
@tab Docker Compose
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
df -h
```

Dai più spazio al disco del server, o fai conservare meno a OneUptime: attiva la pulizia automatica sotto **Criterio di capacità di ClickHouse** nella pagina **ClickHouse** di Integrità di OneUptime, e accorcia la conservazione dei progetti che inviano di più.
@tab Kubernetes
```bash
echo "SELECT name, path, formatReadableSize(free_space) AS free, formatReadableSize(total_space) AS total FROM system.disks;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl get pvc
```

Aumenta `clickhouse.persistence.size` ed esegui `helm upgrade`: il chart ingrandisce il volume sul posto quando la sua storage class lo consente. Oppure attiva la pulizia automatica sotto **Criterio di capacità di ClickHouse** nella pagina **ClickHouse** di Integrità di OneUptime.
:::

Un disco che secondo le previsioni si riempirà presto ha la stessa correzione: [Quando si riempie](/docs/self-hosted/clickhouse-disk#quando-si-riempie) spiega come OneUptime lo prevede.

### Schema di ClickHouse

Ogni aggiornamento sincronizza le tabelle di ClickHouse con i modelli della release. La sincronizzazione aggiunge soltanto: una colonna il cui tipo differisce dal modello resta com'è, e una vista materializzata che non riesce a creare viene tralasciata, quindi la telemetria che quella vista riempie smette di arrivarci. La pagina **Migrazioni** di Integrità di OneUptime elenca ciò che l'ultima sincronizzazione non è riuscita a fare. Una migrazione dei dati della release potrebbe ancora cambiarlo. Quando non ne resta nessuna, apri una issue sul GitHub di OneUptime con ciò che elenca quella pagina: cambiare una colonna, o ricostruire una vista, è compito di una migrazione dei dati.

:::tabs
@tab Docker Compose
OneUptime sincronizza lo schema all'avvio. Leggi ciò che la sincronizzazione ha scritto nel log, e il tipo della colonna in ClickHouse:

```bash
npm run logs -- app | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```
@tab Kubernetes
Il Job migrate del chart sincronizza lo schema, una volta per ogni `helm upgrade`. Leggi ciò che la sincronizzazione ha scritto nel log, e il tipo della colonna in ClickHouse:

```bash
kubectl logs -l app=my-oneuptime-migrate --tail=-1 | grep "ClickHouse schema sync"
echo "SELECT database, table, name, type FROM system.columns WHERE table = '<table>' AND name = '<column>';" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Con `migrate.enabled: false`, lo sincronizzano i pod dell'app all'avvio: leggi invece `kubectl logs deploy/my-oneuptime-app --tail=2000`.
:::

### Voci del log di audit non salvate

Un worker salva ogni voce del log di audit in ClickHouse, e riprova per circa un giorno quando ClickHouse la rifiuta. Il risultato dice quante voci, almeno, non sono ancora salvate: la coda del log di audit conserva i job che le contengono, gli ultimi 10.000 job, finché un amministratore principale non li ritenta o li scarta, e le voci non sono salvate da nessun'altra parte. Prima scopri perché ClickHouse rifiuta gli inserimenti, ad esempio un disco senza spazio: vedi [Quando ClickHouse rifiuta la telemetria](/docs/self-hosted/clickhouse-disk#quando-clickhouse-rifiuta-la-telemetria). Quando li accetta, scegli **Riprova** sotto questo risultato nella prima pagina di **Integrità di OneUptime** nell'Admin Dashboard. **Scarta** li elimina per sempre. Vedi [Quando non è stato possibile salvare le voci del log di audit](/docs/self-hosted/architecture#quando-non-è-stato-possibile-salvare-le-voci-del-log-di-audit).

:::tabs
@tab Docker Compose
`npm run doctor` dice quante voci non sono salvate, finché non vengono salvate o scartate:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` dice quante voci non sono salvate, finché non vengono salvate o scartate:

```bash
helm test my-oneuptime --logs
```
:::

## Telemetria e orologi

### Telemetria rifiutata

OneUptime rifiuta la telemetria che non riesce a smaltire, e dice ai mittenti di riprovare più tardi. Rifiuta la telemetria di ogni progetto finché Valkey usa più di `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT` della sua memoria. Il buffer in cui la telemetria attende ClickHouse ha limiti propri: vedi [Buffer della telemetria quasi pieno](#buffer-della-telemetria-quasi-pieno). I monitor continuano a controllare in ogni caso.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec valkey sh -c 'REDISCLI_AUTH="$VALKEY_PASSWORD" valkey-cli INFO memory' | grep -E 'used_memory_human|maxmemory_human'
npm run logs -- app
```

Per ogni progetto: dai più memoria a Valkey con `VALKEY_MAX_MEMORY` in `config.env`. OneUptime non vi conserva né telemetria né job in background, quindi scopri che cosa lo riempie, per esempio un altro programma che usa lo stesso Valkey. Per un progetto: imposta i suoi budget nella sua pagina **Budget di acquisizione**. Poi esegui `npm start`.
@tab Kubernetes
```bash
kubectl exec my-oneuptime-valkey-0 -c valkey -- valkey-cli INFO memory | grep -E 'used_memory_human|maxmemory_human'
kubectl logs deploy/my-oneuptime-app --tail=200
```

Per ogni progetto: aumenta `valkey.master.resources.limits.memory`. OneUptime non vi conserva né telemetria né job in background, quindi scopri che cosa lo riempie, per esempio un altro programma che usa lo stesso Valkey. Per un progetto: imposta i suoi budget nella sua pagina **Budget di acquisizione**. Poi esegui `helm upgrade`.
:::

### Buffer della telemetria quasi pieno

Ogni processo di OneUptime che riceve telemetria la tiene in un buffer sul proprio disco finché ClickHouse non la archivia. Quando ClickHouse archivia la telemetria più lentamente di quanto arrivi, il buffer si riempie: dall'85% il processo rifiuta la telemetria di ogni progetto finché il buffer non scende di nuovo sotto il 68%, e da metà pieno rifiuta la telemetria di un progetto che occupa metà del buffer o più. Ai mittenti viene detto di riprovare più tardi. I monitor continuano a controllare in ogni caso.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | sh Scripts/Install/WithConfig.sh docker compose exec -T clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Risolvi prima ciò che rallenta ClickHouse: [Contropressione inserimenti ClickHouse](#contropressione-inserimenti-clickhouse) e [Disco ClickHouse](#disco-clickhouse) spiegano come. Per un progetto che occupa la maggior parte del buffer: imposta i suoi budget nella sua pagina **Budget di acquisizione**. Per consentire al buffer di contenere di più mentre ClickHouse recupera, aumenta `TELEMETRY_FANIN_MAX_PENDING_BYTES` in `config.env`: il buffer può crescere fino a quattro volte tanto sul disco. Poi esegui `npm start`.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -i "wal drain"
echo "SELECT name, value, last_error_time, last_error_message FROM system.errors WHERE last_error_time > now() - INTERVAL 1 HOUR ORDER BY value DESC LIMIT 10;" | kubectl exec -i my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
```

Risolvi prima ciò che rallenta ClickHouse: [Contropressione inserimenti ClickHouse](#contropressione-inserimenti-clickhouse) e [Disco ClickHouse](#disco-clickhouse) spiegano come. Per un progetto che occupa la maggior parte del buffer: imposta i suoi budget nella sua pagina **Budget di acquisizione**. Ogni pod dell'app ha il proprio buffer: per consentirgli di contenere di più mentre ClickHouse recupera, aumenta `app.telemetryFanInMaxPendingBytes`; il buffer può crescere fino a quattro volte tanto sul disco del pod. Poi esegui `helm upgrade`.
:::

### Orologi non allineati

L'orologio dell'app di OneUptime e quello di un archivio di dati differiscono. OneUptime confronta gli orari che scrivono entrambi, quindi monitor e sonde possono sembrare in ritardo o offline, e ai grafici possono mancare dati. Attiva la sincronizzazione dell'ora, con chrony o systemd-timesyncd, ovunque un orologio sia sfasato.

:::tabs
@tab Docker Compose
I container usano l'orologio dell'host. Controllalo sul server, e sull'host dell'archivio di dati se gira altrove:

```bash
timedatectl status
```

`System clock synchronized: no`: attiva la sincronizzazione dell'ora, ad esempio `sudo timedatectl set-ntp true`.
@tab Kubernetes
I pod usano l'orologio del loro nodo. Confronta quello dell'app e di ogni archivio di dati con il tuo:

```bash
date -u
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
kubectl exec my-oneuptime-postgresql-0 -c postgresql -- date -u
kubectl exec my-oneuptime-clickhouse-shard0-0 -c clickhouse -- date -u
kubectl exec my-oneuptime-valkey-0 -c valkey -- date -u
```

Attiva la sincronizzazione dell'ora su ogni nodo il cui orologio è sfasato, e sull'host dell'archivio di dati se gira fuori dal cluster.
:::

## Sonde

### Batching della sonda

Una sonda esegue molti worker di monitoraggio che prendono ciascuno pochi monitor alla volta, quindi chiede lavoro a PostgreSQL molto più spesso del necessario. Meno worker che prendono ciascuno più monitor ne controllano altrettanti con meno query.

:::tabs
@tab Docker Compose
`config.env` configura le due sonde che OneUptime esegue: aumenta `GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT` (ad esempio a `50`) e abbassa `GLOBAL_PROBE_1_MONITORING_WORKERS`, e lo stesso per `GLOBAL_PROBE_2_`. Poi esegui `npm start`. Una sonda che esegui tu accetta `PROBE_MONITOR_FETCH_LIMIT` e `PROBE_MONITORING_WORKERS`.
@tab Kubernetes
Aumenta `probes.<name>.monitorFetchLimit` (ad esempio a `50`) e abbassa `probes.<name>.monitoringWorkers` nei tuoi valori Helm, poi esegui `helm upgrade`. Una sonda che esegui tu accetta `PROBE_MONITOR_FETCH_LIMIT` e `PROBE_MONITORING_WORKERS`.
:::

### Ping ICMP della sonda

La sonda non può inviare ping ICMP nativi, quindi i monitor ping ripiegano su un'alternativa o falliscono. Una sonda ha bisogno della capability `NET_RAW`, o di un `net.ipv4.ping_group_range` che includa il suo utente.

Vedi [Che cosa serve a una sonda per il ping](/docs/probe/custom-probe#che-cosa-serve-a-una-sonda-per-il-ping).

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
```

Le sonde di OneUptime `probe-1` e `probe-2` ricevono `NET_RAW`. Se il rilievo nomina `no-new-privileges`, i tuoi file Compose sono più vecchi dell'immagine della sonda: esegui `npm run update`, che porta entrambi alla stessa release. Una sonda che esegui tu: aggiungi `--cap-add NET_RAW` al suo `docker run`, o `cap_add: [NET_RAW]` al suo servizio Compose.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Il chart imposta il sysctl `net.ipv4.ping_group_range` su `0 2147483647` per i pod delle sue sonde, così fanno ping senza la capability `NET_RAW`. Se una sonda ancora non riesce a fare ping, aggiungi quel sysctl a `probes.<name>.podSecurityContext.sysctls` nei tuoi valori Helm: una lista impostata lì sostituisce quella del chart.
:::

### Browser sintetico della sonda

La sonda non può eseguire controlli sintetici nel browser, perché nessun `browser-runner` le risponde. I browser girano in un secondo container accanto alla sonda. Il risultato dice cosa ha trovato la sonda, e un monitor sintetico che nessun'altra sonda controlla non viene controllato finché non risponde.

:::tabs
@tab Docker Compose
```bash
npm run ps
npm run logs -- browser-runner
```

`npm start` avvia `browser-runner` accanto a `probe-1`: eseguilo quando l'elenco non ne ha. Quando il suo log dice che la porta 4100 è in uso, imposta `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` in `config.env` su una porta libera, poi esegui `npm start`. Una sonda che esegui tu, o `probe-2`, ne richiede uno proprio: vedi [Eseguire i monitor sintetici](/docs/probe/custom-probe#eseguire-i-monitor-sintetici).
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-probe-one -c browser-runner --tail=200
```

Il chart esegue `browser-runner` nel pod di ogni sonda. Quando il pod non ha quel container, `probes.<name>.browserRunner.enabled` è `false` nei tuoi valori Helm: impostalo su `true`, poi esegui `helm upgrade`. Una sonda che esegui tu ne richiede uno proprio: vedi [Eseguire i monitor sintetici](/docs/probe/custom-probe#eseguire-i-monitor-sintetici).
:::

Una sonda precedente alla 18.8 esegue i browser da sé. Aggiornala, oppure dalle Chromium e almeno 512 MiB di `/dev/shm`.

### Stato repliche della sonda

Alcune copie di una sonda sono in difficoltà, quindi i loro monitor vengono controllati in ritardo o per nulla. Ogni tipo di difficoltà è un risultato a sé: indica le copie per hostname, e l'unica impostazione per quel tipo. Sotto **Repliche delle sonde** nella pagina **Sonde globali** di Integrità di OneUptime, ogni copia di ogni sonda connessa è elencata con il suo hostname, la sua versione, quando ha inviato dati l'ultima volta e cosa non va.

- **Risultati scartati**: la sonda non è riuscita a consegnare a OneUptime i risultati dei controlli. OneUptime si stava riavviando o non era raggiungibile, o ha risposto di essere occupato mentre la sua coda era piena, e il log della sonda dice quale delle tre. Nessuna impostazione della sonda li recupera: sistema la causa, poi riavvia la sonda, perché il conteggio parte da quando si è avviata.
- **Controlli sintetici in attesa**: ha più controlli sintetici di quanti ne esegua contemporaneamente. Lasciagliene eseguire di più, e dagli la memoria necessaria: fino a 1,5 GiB ciascuno.
- **Interrogazioni dei dispositivi in attesa**: interroga contemporaneamente tutti i dispositivi di rete che può. Lasciagliene interrogare di più, e dagli la CPU adeguata.
- **CPU insufficiente**: si blocca, quindi i suoi controlli possono andare in timeout e i loro monitor sembrare inattivi. Dagli più CPU.

:::tabs
@tab Docker Compose
```bash
npm run logs -- probe-1
docker stats --no-stream
```

Imposta questi valori in `config.env` per `probe-1`, o gli stessi con `GLOBAL_PROBE_2_` per `probe-2`, poi esegui `npm start`:

- Controlli sintetici in attesa: aumenta `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY`. Una volta impostato, `npm start` non dà alla sonda alcun limite di memoria, quindi la memoria deve averla il server.
- Interrogazioni dei dispositivi in attesa: aumenta `GLOBAL_PROBE_1_NETWORK_DEVICE_POLL_CONCURRENCY`.
- CPU insufficiente: le sonde non hanno un'impostazione della CPU. Dai più CPU al server, o abbassa `GLOBAL_PROBE_1_MONITORING_WORKERS`.
@tab Kubernetes
```bash
kubectl top pods -l app=my-oneuptime-probe-one
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Imposta questi valori nei tuoi valori Helm, poi esegui `helm upgrade`:

- Controlli sintetici in attesa: aumenta `probes.<name>.syntheticMonitorMaxConcurrency`, e di conseguenza `probes.<name>.browserRunner.resources.limits.memory`, circa 1,5 GiB per ciascuno. La sonda ne esegue contemporaneamente quanti ne entrano nel suo limite di memoria, fino a 4: finché il limite la costringe a meno, aumenta il limite.
- Interrogazioni dei dispositivi in attesa: aumenta `probes.<name>.networkDevicePollConcurrency`.
- CPU insufficiente: aumenta `probes.<name>.resources.requests.cpu`, e con esso il suo limite di CPU se ne ha uno.
:::

Una sonda che esegui tu accetta `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`, `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` e `PROBE_MONITORING_WORKERS`.

### Orologio della sonda

L'orologio di una sonda globale era sfasato di più di 30 secondi rispetto a quello di OneUptime quando si è collegata, della quantità indicata dal risultato. I codici monouso che genera per i monitor che accedono con essi possono fallire, e gli orari che appone ai suoi controlli sono sfasati altrettanto. Oltre i cinque minuti è un risultato da sistemare. Attiva la sincronizzazione dell'ora, con chrony o systemd-timesyncd, dove gira la sonda.

:::tabs
@tab Docker Compose
Le sonde di OneUptime `probe-1` e `probe-2` usano l'orologio del server. Controllalo:

```bash
timedatectl status
```

`System clock synchronized: no`: attiva la sincronizzazione dell'ora, ad esempio `sudo timedatectl set-ntp true`.
@tab Kubernetes
I pod di una sonda usano l'orologio del loro nodo. Confronta quello della sonda con quello dell'app:

```bash
kubectl exec deploy/my-oneuptime-probe-one -- oneuptime in-container date
kubectl exec deploy/my-oneuptime-app -- oneuptime in-container date
```

Attiva la sincronizzazione dell'ora sul nodo il cui orologio è sfasato.
:::

### Accesso a internet della sonda

Una sonda globale ha raggiunto internet e poi ha perso l'accesso. All'avvio, e ogni dieci minuti, interroga siti noti tramite HTTPS, attraverso le sue impostazioni proxy, e dall'ora indicata dal risultato non ne ha raggiunto nessuno. Finché non li raggiunge di nuovo, trattiene i risultati dei suoi controlli falliti di indirizzi pubblici, così i loro monitor mantengono il loro stato invece di aprire ciascuno un incidente, e continua a inviare i suoi controlli di indirizzi privati. Un'esecuzione di **Testa il monitor** non viene mai trattenuta. Ripristina la via d'uscita della sonda verso internet: le sue regole del firewall, il suo proxy (`HTTP_PROXY`, `HTTPS_PROXY`), il suo resolver DNS e il suo gateway NAT. Una sonda che non ha raggiunto i siti dal suo avvio viene considerata air-gapped, e invia i suoi controlli falliti come prima. Una sonda che esegui tu li invia tutti con `PROBE_HOLD_RESULTS_WHEN_OFFLINE=false`.

Per segnalare ogni controllo fallito di un indirizzo pubblico invece di trattenerlo mentre una sonda globale è offline, imposta `GLOBAL_PROBE_1_HOLD_RESULTS_WHEN_OFFLINE=false` in `config.env` (`GLOBAL_PROBE_2_HOLD_RESULTS_WHEN_OFFLINE` per `probe-2`) ed esegui `npm start` con Docker Compose, oppure imposta `probes.<name>.holdResultsWhenOffline: false` nei tuoi valori Helm ed esegui `helm upgrade` su Kubernetes. In una rete tenuta apposta fuori da internet, disattiva il controllo stesso negli stessi punti, con `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` o `probes.<name>.internetAccessCheckEnabled: false`: la sonda non interroga più nessuno di questi siti, e questo risultato non compare per lei.

Il log della sonda dice quando ha perso l'accesso, perché, e quando ha raggiunto di nuovo internet:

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

### Concordanza tra le sonde

Una sonda globale ha fallito la maggior parte dei suoi controlli di monitor che altre sonde hanno visto attivi negli ultimi 10 minuti, quindi è più probabile che il problema sia nel percorso da questa sonda a quei monitor che nei monitor stessi. Vengono contati solo i monitor controllati da due o più sonde. Confronta ciò che questa sonda riesce a raggiungere con ciò che raggiungono le altre: le sue regole del firewall, il proxy, il resolver DNS e le route verso gli indirizzi di quei monitor. Il suo log dice perché ogni controllo è fallito:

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

### Una sonda globale ha smesso di inviare dati

Una sonda globale non invia dati dall'ora indicata dal risultato, mentre un'altra sonda globale continua a farlo. I suoi monitor vengono controllati solo dalle loro altre sonde, e un monitor che nessun'altra sonda controlla non viene controllato affatto: il risultato dice quanti di ciascuno. Le cause abituali: il suo container o pod si è fermato o continua a riavviarsi, non riesce a raggiungere l'indirizzo di OneUptime, oppure il server non conosce più la sua chiave. Se non la esegui più, sposta i suoi monitor su un'altra sonda globale con **Sposta i monitor** in **Impostazioni > Sonde globali**, poi eliminala lì.

:::tabs
@tab Docker Compose
Verifica se è in esecuzione, e leggi perché si è fermata:

```bash
npm run ps
npm run logs -- probe-1
```

Poi esegui `npm start` per riavviarla. Per la seconda sonda, usa `probe-2`.
@tab Kubernetes
Verifica se è in esecuzione, e leggi perché si è fermata:

```bash
kubectl get pods | grep probe
kubectl logs deploy/my-oneuptime-probe-one --tail=200
```

Poi riavviala con `kubectl rollout restart deploy/my-oneuptime-probe-one`. Ogni sonda di `probes` nei valori Helm gira come `my-oneuptime-probe-<key>`.
:::

## Indirizzo e certificati

**Rete e domini**, in **Integrità di OneUptime** nell'Admin Dashboard, mostra in un'unica pagina ciò che questa sezione controlla, con la soluzione di ogni cosa che non va: il tuo indirizzo aperto come lo aprono i visitatori (il suo nome, il nome host e l'HTTPS con cui raggiunge OneUptime, i WebSocket, le richieste da 50 MB, OTLP su gRPC, HSTS e il certificato che ricevono le persone), come OneUptime distingue gli indirizzi dei visitatori, quanti domini personalizzati hanno i progetti, quanti dei loro certificati non si rinnovano o scadono e perché, e ogni servizio esterno al server usato dalle sue impostazioni, raggiunto direttamente o attraverso il tuo proxy in uscita. Interroga solo gli host indicati dalle tue impostazioni. Conta i domini personalizzati senza nominarne nessuno: ognuno appartiene al suo progetto, il cui **Stato della configurazione** dice cosa non va. Aprire la pagina mostra ciò che i controlli hanno trovato l'ultima volta, e li esegue quando nessuno è stato eseguito nell'ultimo giorno; **Esegui di nuovo** li esegue subito. **Copia per il supporto** copia tutto, e il Pacchetto di supporto contiene lo stesso in `networkAndDomains`.

### Indirizzo visitatore condiviso

Diverse persone hanno effettuato l'accesso da un unico indirizzo di rete privato. OneUptime conta un visitatore in base al suo indirizzo, quindi le conta come una sola: gli accessi falliti di una persona possono bloccare fuori le altre. Di solito qualcosa davanti a OneUptime gli passa ogni visitatore con un indirizzo suo. Non serve cambiare nulla se queste persone condividono un unico computer o un'unica VPN.

Un tuo proxy può inoltrare l'indirizzo di ogni visitatore, ma OneUptime può fidarsene solo finché il proxy è l'unica via d'accesso: chiunque raggiunga OneUptime aggirando il proxy sceglie l'indirizzo che OneUptime vede. Quindi prima rendi il proxy l'unica via d'accesso, poi contalo.

:::tabs
@tab Docker Compose
Senza un tuo proxy, è Docker: passa a OneUptime chiunque arrivi tramite IPv6 con un unico indirizzo. Attiva IPv6 per la rete di OneUptime, come mostra [Indirizzi dei visitatori](/docs/installation/docker-compose#indirizzi-dei-visitatori).

Dietro un tuo proxy su questo server, pubblica le porte di OneUptime solo sull'indirizzo di loopback, così che i visitatori lo raggiungano soltanto attraverso il proxy. Poi conta il proxy:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
TRUSTED_PROXY_HOPS=2
```

`TRUSTED_PROXY_HOPS=2` conta il tuo proxy e l'ingress di OneUptime: aggiungine uno per ogni altro proxy che aggiunge voci a `X-Forwarded-For`, come una CDN. Poi esegui `npm start`. Con il proxy su un'altra macchina, lascia che solo il proxy raggiunga le porte 80 e 443, con il tuo firewall. [Usare il tuo reverse proxy](/docs/installation/docker-compose#usare-il-tuo-reverse-proxy) ha ogni passaggio. Un load balancer che termina da sé ogni connessione, come quello di DigitalOcean o di Hetzner, non aggiunge alcun `X-Forwarded-For`: fagli inviare il protocollo PROXY, e imposta `INGRESS_PROXY_PROTOCOL=true` con i suoi indirizzi in `INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES`, come mostra [Dietro un load balancer che invia il protocollo PROXY](/docs/installation/docker-compose#dietro-un-load-balancer-che-invia-il-protocollo-proxy).
@tab Kubernetes
Con il Service del gateway del chart come `LoadBalancer` o `NodePort`, conserva l'indirizzo di ogni visitatore lungo la strada verso il gateway. Imposta questo nei tuoi valori Helm, poi esegui `helm upgrade`:

```yaml title="values.yaml"
nginx:
  service:
    externalTrafficPolicy: Local
```

Dietro un tuo ingress controller (`ingress.enabled`), imposta invece `externalTrafficPolicy: Local` sul Service del controller stesso. Il chart rende interno il Service del gateway, così che il controller sia l'unica via d'accesso, e imposta `trustedProxyHops` per la classe del controller.

Un load balancer che termina da sé la connessione, come un AWS Classic Load Balancer, mostra il proprio indirizzo qualunque sia la policy: fagli inviare il protocollo PROXY, e imposta `nginx.proxyProtocol.enabled: true` con i suoi indirizzi in `nginx.proxyProtocol.trustedAddresses`, come mostra [Dietro un load balancer che invia il protocollo PROXY](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-a-load-balancer-that-sends-the-proxy-protocol) nella guida del chart; oppure metti davanti un ingress controller che legge il protocollo PROXY, e fai entrare le persone attraverso l'Ingress del chart. Non aumentare `trustedProxyHops` per compensare un indirizzo condiviso: oltre i proxy da cui un visitatore passa davvero, legge una voce che scrive il visitatore stesso.
:::

### Aggiornamenti in tempo reale

Le pagine si aggiornano da sole tramite una connessione a `/realtime/socket`. Un proxy davanti a OneUptime che non inoltra le intestazioni `Upgrade` e `Connection` blocca i WebSocket; uno che chiude le connessioni che restano aperte li interrompe; uno che distribuisce le richieste di long polling di una pagina su più server App rompe il fallback. Quando nessuna delle connessioni di un intero giorno ha avuto un WebSocket, OneUptime dice che un proxy davanti a lui blocca i WebSocket, con la soluzione per il proxy che [il controllo dell'indirizzo](#il-proxy-davanti-a-oneuptime) ha nominato per ultimo; una sola connessione WebSocket la fa sparire.

:::tabs
@tab Docker Compose
Il tuo proxy deve inoltrare gli header `Upgrade` e `Connection` per `/realtime/socket`, e tenere aperte le connessioni per più di un minuto. [Configura il proxy](/docs/installation/docker-compose#configura-il-proxy) ha le impostazioni per Caddy, NGINX e Traefik.
@tab Kubernetes
Il gateway di OneUptime inoltra i WebSocket. Dietro un tuo ingress controller, aumenta i suoi timeout di lettura e di invio oltre un minuto, e lascia che inoltri i WebSocket: vedi [Gli aggiornamenti in tempo reale non raggiungono il browser](/docs/installation/kubernetes#gli-aggiornamenti-in-tempo-reale-non-raggiungono-il-browser).
:::

### Il proxy davanti a OneUptime

`npm run doctor` e `diagnose.sh` fanno aprire a OneUptime l'indirizzo che aprono le persone, attraverso qualunque cosa gli stia davanti, come fanno browser ed exporter. Ogni cosa che non passa è una rilevazione, con la riga da cambiare nel proxy che ha risposto:

- **Il nome host.** OneUptime distingue il proprio indirizzo, le pagine di stato e i domini personalizzati dall'intestazione `Host`, quindi il proxy deve inoltrare quella inviata dal browser. Nginx: `proxy_set_header Host $host;`. Apache: `ProxyPreserveHost On`.
- **HTTPS.** Un proxy che termina TLS deve inviare `X-Forwarded-Proto: https`, altrimenti OneUptime scrive link `http://` e non mantiene i cookie di accesso su HTTPS. Nginx: `proxy_set_header X-Forwarded-Proto $scheme;`.
- **WebSocket.** Gli aggiornamenti in tempo reale aprono un WebSocket su `/realtime/`. Senza, le pagine ripiegano sul long polling, che è più lento e richiede che le richieste di ogni pagina raggiungano lo stesso server App. Nginx: `proxy_http_version 1.1;`, `proxy_set_header Upgrade $http_upgrade;` e `proxy_set_header Connection "upgrade";`. Cloudflare: **WebSockets**, in **Network**.
- **Richieste da 50 MB.** OneUptime accetta richieste fino a 50 MB: allegati, screenshot delle sonde, lotti di telemetria. Nginx rifiuta più di 1 MB se non indicato diversamente: `client_max_body_size 50M;`. ingress-nginx: l'annotazione `nginx.ingress.kubernetes.io/proxy-body-size: 50m`.
- **OTLP su gRPC.** Nulla da cambiare a meno che degli exporter non inviino OTLP su gRPC a questo indirizzo. Allora il proxy deve parlare HTTP/2 ed essere configurato come spiega [Attraverso il tuo proxy](/docs/installation/docker-compose#attraverso-il-tuo-proxy).

OneUptime riconosce il proxy dalle sue risposte: le sue intestazioni `Server` e `Via`, e le sue pagine di errore. Nginx, ingress-nginx, Apache, Caddy, Traefik, HAProxy, Cloudflare e i load balancer di AWS e di Google Cloud ricevono ciascuno la propria riga; qualsiasi altro riceve le righe di quelli più comuni. Il controllo invia circa 55 MB attraverso il proxy, di cui OneUptime non conserva nulla. Un `HOST` del server stesso, come `localhost`, non viene controllato.

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Cambia nel tuo proxy la riga che una rilevazione nomina, ricarica il proxy, poi esegui di nuovo `npm run doctor`. [Configura il proxy](/docs/installation/docker-compose#configura-il-proxy) ha configurazioni per Caddy e Nginx che lasciano passare tutto. Senza un tuo proxy, risponde l'ingress di OneUptime, che lascia passare tutto.
@tab Kubernetes
```bash
bash diagnose.sh
```

`diagnose.sh` esegue il controllo da un pod dell'app, attraverso qualunque cosa stia davanti alla release: [Controllare l'installazione](/docs/installation/kubernetes#controllare-linstallazione) dice come ottenerlo. Il gateway del chart lascia passare tutto, e così un ingress controller di classe `nginx` (`ingress.enabled`), con le annotazioni che il chart imposta sul suo Ingress. Per un'altra classe, aggiungi ciò che serve al suo controller in `ingress.annotations` nei tuoi valori Helm, poi esegui di nuovo `helm upgrade` e `diagnose.sh`. Un load balancer o una CDN davanti al cluster si configura nella sua console.
:::

### Certificato TLS

Il certificato di uno dei domini di OneUptime è scaduto, quindi i browser lo rifiutano. OneUptime rinnova da sé i certificati ottenuti da Let's Encrypt; quando il rinnovo fallisce, le cause abituali sono un record DNS che non punta più al server, o le porte 80 e 443 che Let's Encrypt non riesce a raggiungere.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
echo | openssl s_client -connect <domain>:443 -servername <domain> 2>/dev/null | openssl x509 -noout -dates
```

Punta il record DNS del dominio al server, apri le porte 80 e 443 verso internet, poi esegui `npm start`.
@tab Kubernetes
```bash
kubectl describe certificate -A
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Punta il record DNS del dominio al load balancer del cluster, e lascia che Let's Encrypt raggiunga le porte 80 e 443. Con cert-manager, `kubectl describe certificate` dice perché non si è rinnovato.
:::

### Certificati dei domini personalizzati

OneUptime non riesce a rinnovare i certificati dei domini personalizzati di alcuni progetti, per una causa su questo server: la porta 80 è chiusa a internet, il server non raggiunge Let's Encrypt, o il suo account Let's Encrypt ha raggiunto un limite. Il riscontro compare quando i rinnovi falliscono da un giorno e a un certificato restano meno di tre settimane, così c'è tempo prima che i browser rifiutino il dominio. Un dominio che fallisce per una causa propria, come il suo record DNS, non viene contato: ricevono invece un'email i proprietari del suo progetto.

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```

Apri la porta 80 verso internet, nel firewall del server e presso il tuo provider cloud, e fai in modo che arrivi a OneUptime: un proxy davanti deve lasciar passare `/.well-known/acme-challenge/`. Lascia che il server raggiunga `acme-v02.api.letsencrypt.org` in HTTPS.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=500 | grep -A 5 CoreSSL
```

Lascia che Let's Encrypt raggiunga la porta 80 del load balancer del cluster, e fai in modo che un proxy davanti a OneUptime lasci passare `/.well-known/acme-challenge/`. Lascia che i pod di OneUptime raggiungano `acme-v02.api.letsencrypt.org` in HTTPS.
:::

Non c'è nulla da riavviare: OneUptime riprova da sé, al massimo sei ore dopo l'ultimo tentativo. **Rete e domini** conta i domini personalizzati che ancora non si rinnovano, per motivo.

### Verifica certificati TLS

`NODE_TLS_REJECT_UNAUTHORIZED=0` disattiva la verifica dei certificati per ogni connessione HTTPS che OneUptime apre, quindi chiunque sulla rete può leggere e modificare ciò che invia. Fidati invece dell'autorità di certificazione che usa la tua rete, con una sola impostazione: [Fidarsi della tua autorità di certificazione](/docs/self-hosted/private-network-access#fidarsi-della-tua-autorità-di-certificazione) ha ogni passaggio.

:::tabs
@tab Docker Compose
Rimuovi `NODE_TLS_REJECT_UNAUTHORIZED` dal `docker-compose.override.yml` che lo imposta: `config.env` non lo passa a nessun container, e nemmeno `NODE_EXTRA_CA_CERTS`. Metti il certificato della tua autorità di certificazione in un file PEM sul server, e indicalo con `TRUSTED_CA_CERTIFICATES_FILE` in `config.env`. Poi esegui `npm start`.
@tab Kubernetes
Imposta `ssl.skipVerification` su `false`, e rimuovi `NODE_TLS_REJECT_UNAUTHORIZED` da qualsiasi `extraEnv`. Fornisci il certificato della tua autorità di certificazione in `ssl.trustedCaBundle`, che lo monta in ogni pod che esegue il codice di OneUptime. Poi esegui `helm upgrade`.
:::

### La tua autorità di certificazione

OneUptime si fida delle autorità di certificazione tue che gli vengono fornite, oltre a quelle pubbliche: per un relay SMTP, un provider SSO, un webhook, un sito monitorato o un proxy che ispeziona il TLS. Il risultato dice che il loro file non si è potuto leggere o non contiene alcun certificato, quindi OneUptime rifiuta i server che esse hanno firmato, oppure che una di esse scade presto o è scaduta.

:::tabs
@tab Docker Compose
```bash
grep TRUSTED_CA_CERTIFICATES_FILE config.env
openssl crl2pkcs7 -nocrl -certfile <that file> | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

Il secondo comando elenca i certificati nel file indicato da `TRUSTED_CA_CERTIFICATES_FILE`: la scadenza di ciascuno, poi il suo soggetto. Metti i certificati delle tue autorità di certificazione in quel file in formato PEM, compresi quelli rinnovati, e rendilo leggibile da tutti (`chmod 644`). Poi riavvia OneUptime: `npm stop`, poi `npm start`. Anche `npm run doctor` controlla il file.
@tab Kubernetes
```bash
helm get values my-oneuptime --all | grep -A 4 trustedCaBundle
kubectl get configmap <its existingConfigMap> -o jsonpath='{.data.ca\.crt}' > ca.pem
openssl crl2pkcs7 -nocrl -certfile ca.pem | openssl pkcs7 -print_certs -text -noout | grep -E 'Subject:|Not After'
```

L'ultimo comando elenca i certificati nel bundle: la scadenza di ciascuno, poi il suo soggetto; con `ssl.trustedCaBundle.pem`, mettili tu in `ca.pem`; con una chiave diversa da `ca.crt`, indicala al posto di `ca\.crt`. Metti i certificati delle tue autorità di certificazione nel bundle in formato PEM, compresi quelli rinnovati. Poi esegui `helm upgrade`, e riavvia i pod di OneUptime quando il bundle è una tua ConfigMap o un tuo Secret: lo leggono all'avvio.
:::

[Fidarsi della tua autorità di certificazione](/docs/self-hosted/private-network-access#fidarsi-della-tua-autorità-di-certificazione) ha ogni passaggio.

## Impostazioni, licenza e messaggistica

### Configurazione ambiente

Un'impostazione che OneUptime ha letto all'avvio ha un valore che non può usare, quindi è tornato al valore predefinito. Il risultato indica ogni impostazione.

:::tabs
@tab Docker Compose
```bash
grep -n -E '^(<SETTING>)=' config.env
npm run doctor
```

Correggi il valore in `config.env`: un numero dove è atteso un numero, `true` o `false` per un interruttore. Poi esegui `npm start`.
@tab Kubernetes
```bash
kubectl get deploy my-oneuptime-app -o yaml | grep -A 1 '<SETTING>'
```

Correggi il valore nei tuoi valori Helm, poi esegui `helm upgrade`.
:::

### Migrazione all'avvio

A ogni avvio di OneUptime, e in ogni Job migrate su Kubernetes, le sue migrazioni all'avvio applicano ciò che imposta l'ambiente, come il provider LLM di `GLOBAL_LLM_PROVIDER_*`. Una che fallisce viene saltata perché OneUptime si avvii comunque, e ciò che applica non è stato applicato. Il suo errore, nella pagina **Migrazioni** di Integrità di OneUptime e nel log, indica cosa correggere, il più delle volte un'impostazione. Il risultato scompare quando la migrazione viene eseguita senza fallire.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep -A 5 "Startup Migration Failed"
```

Correggi l'impostazione in `config.env`, poi esegui `npm start`: OneUptime esegue le sue migrazioni all'avvio mentre si avvia.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep -A 5 "Startup Migration Failed"
kubectl rollout restart deployment/my-oneuptime-app
```

Correggi il valore nei tuoi valori Helm ed esegui `helm upgrade`, oppure, quando nessun valore cambia, riavvia i pod dell'app: ognuno esegue le migrazioni all'avvio mentre si avvia.
:::

### Autenticazione a due fattori per gli amministratori principali

Un amministratore principale può cambiare ogni impostazione di questo server e gestire ogni progetto e utente, quindi una password rubata basterebbe per prenderne il controllo. Il risultato indica ogni amministratore principale che accede con la sola password. Ognuno di loro attiva l'autenticazione a due fattori nel proprio profilo nella Dashboard, come mostra [Attivare l'autenticazione a due fattori](/docs/introduction/your-account#attivare-lautenticazione-a-due-fattori). Oppure attiva **Richiedi l'autenticazione a due fattori a ogni amministratore master** in **Admin Dashboard > Impostazioni > Autenticazione**: ognuno di loro configura allora un'app di autenticazione o una chiave di sicurezza al prossimo accesso. Finché non l'hanno fatto tutti, il risultato non nomina nessuno: dice quanti mancano ancora, e non devi fare nulla. Gli amministratori principali i cui account sono stati creati dal single sign-on sono esclusi: il loro provider di identità chiede il secondo fattore.

:::tabs
@tab Docker Compose
`npm run doctor` indica gli amministratori principali che accedono ancora con la sola password. Eseguilo di nuovo quando avranno attivato l'autenticazione a due fattori:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` indica gli amministratori principali che accedono ancora con la sola password. Eseguilo di nuovo quando avranno attivato l'autenticazione a due fattori:

```bash
helm test my-oneuptime --logs
```
:::

### Licenza Enterprise

La licenza Enterprise è scaduta o non è valida, quindi le funzionalità della Enterprise Edition sono limitate. Apri **Impostazioni > Licenza** nell'Admin Dashboard per vederla, e rinnovala o sostituiscila lì. Le funzionalità Community continuano a funzionare.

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

### Canale di messaggistica

Le notifiche tramite uno dei canali di messaggistica del server, come WhatsApp o Telegram, stanno fallendo, con l'errore indicato dal risultato. Controlla le credenziali del canale nella sua pagina sotto **Impostazioni** nell'Admin Dashboard, e invia un messaggio di prova da lì.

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

### Canale personalizzato

Gli avvisi tramite uno dei canali personalizzati del server non vanno a buon fine dall'ora indicata dal risultato. Lo **Stato** del canale, in **Impostazioni > Canali personalizzati** nell'Admin Dashboard, dice perché: lo stato con cui ha risposto il suo servizio, oppure che il servizio non ha risposto in tempo, ha rifiutato la connessione, ha un nome host che non viene trovato, o un certificato TLS che OneUptime rifiuta. Correggi il servizio, poi seleziona **Invia test** lì: il prossimo avviso o test che va a buon fine fa sparire il risultato. Vedi [Quando un canale smette di consegnare](/docs/self-hosted/custom-notification-channels#quando-un-canale-smette-di-consegnare).

Per vedere se OneUptime raggiunge il servizio, interrogalo dal server di OneUptime stesso. Qualsiasi stato HTTP, anche uno stato di errore, significa che lo raggiunge; altrimenti l'errore dice perché no:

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

### Slack e Microsoft Teams

Le impostazioni delle app Slack e Microsoft Teams sono quelle del server, quindi quando una smette di funzionare, smette in ogni progetto contemporaneamente. Ogni risultato dice cosa non va, con la sua correzione, e rimanda alla guida della sua app: [Slack](/docs/self-hosted/slack-integration#quando-integrità-di-oneuptime-dice-che-lapp-slack-non-funziona) o [Microsoft Teams](/docs/self-hosted/microsoft-teams-integration#quando-integrità-di-oneuptime-dice-che-lapp-microsoft-teams-non-funziona). Copia di nuovo i valori dalla pagina della tua app Slack su api.slack.com, o dalla registrazione dell'app nel portale di Azure, poi impostali:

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

Poi esegui `npm start`.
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

Poi esegui `helm upgrade`.
:::

### Le notifiche di interruzione non raggiungono nessuno

Quando l'email di questo server smette di funzionare, OneUptime non può avvisare gli amministratori principali via email. Li avvisa con una notifica push, su ogni dispositivo con cui hanno effettuato l'accesso all'app OneUptime, o via SMS, al numero indicato nella scheda **Notifiche di interruzione** in **Integrità di OneUptime** nell'Admin Dashboard. Il risultato dice che nessuna delle due raggiungerebbe qualcuno: nessun amministratore principale ha un dispositivo raggiunto dalle notifiche push, e non c'è alcun numero a cui inviare SMS. Accedi all'app OneUptime come amministratore principale, o indica in quella scheda un numero a cui inviare SMS, che passano per le impostazioni SMS del server stesso. Poi seleziona **Invia prova** lì: dice cosa ha fatto ciascuna via. Vedi [Essere avvisati quando l'email o le sonde si fermano](/docs/emails/email-providers#essere-avvisati-quando-lemail-o-le-sonde-si-fermano).

:::tabs
@tab Docker Compose
`npm run doctor` lo segnala finché né le notifiche push né gli SMS raggiungerebbero un amministratore principale:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` lo segnala finché né le notifiche push né gli SMS raggiungerebbero un amministratore principale:

```bash
helm test my-oneuptime --logs
```
:::

### Avvisi di reperibilità non consegnati

Nell'ultima ora alcuni avvisi di reperibilità non sono stati consegnati, in tutti i progetti: il risultato dice quanti, e i codici con cui hanno risposto i provider. **Consegna**, sotto **Integrità di OneUptime** nell'Admin Dashboard, elenca ogni codice con il suo significato, quanti progetti riguarda, e se quegli avvisi sono passati per le impostazioni del server o per quelle di un progetto. Correggi le impostazioni o l'account del provider indicato dal codice: quelle del server nella loro pagina sotto **Impostazioni** nell'Admin Dashboard, e l'account Twilio, il server SMTP o la connessione al workspace di un progetto in quel progetto. Ogni messaggio, e ciò che ha risposto il provider, è nei [log di notifica](/docs/notifications/notification-logs) del suo progetto.

Il risultato scompare un'ora dopo che i fallimenti cessano:

:::tabs
@tab Docker Compose
`npm run doctor` lo elenca fino ad allora:

```bash
npm run doctor
```
@tab Kubernetes
`helm test` lo elenca fino ad allora:

```bash
helm test my-oneuptime --logs
```
:::

### Policy di reperibilità che non partono

Nell'ultima ora non è stato possibile avviare alcune esecuzioni di policy di reperibilità, quindi non hanno avvisato nessuno: il risultato dice quante. Un'esecuzione non parte quando, ad esempio, il database va in timeout o la sua policy è stata eliminata un attimo prima. Il log indica la policy di ogni esecuzione, l'incidente, l'avviso o l'episodio per cui era, e il motivo, su una riga con `could not be started`. La scheda di reperibilità di quel record mostra le esecuzioni che sono partite: avvisa a mano chiunque altro serva. Il risultato scompare un'ora dopo l'ultima esecuzione che non è partita.

:::tabs
@tab Docker Compose
```bash
npm run logs -- app | grep "could not be started"
```

Leggi anche `npm run logs -- worker` quando i container `worker` sono in esecuzione.
@tab Kubernetes
```bash
kubectl logs deploy/my-oneuptime-app --tail=2000 | grep "could not be started"
```

Leggi anche `kubectl logs deploy/my-oneuptime-worker` con `worker.enabled`.
:::

### Email respinte e segnalazioni di spam

Il servizio di posta del server stesso ha segnalato che troppe email inviate dal server nelle ultime 24 ore sono state respinte definitivamente, o segnalate come spam: vedi [Leggere le email respinte e le segnalazioni di spam](/docs/emails/email-providers#leggere-le-email-respinte-e-le-segnalazioni-di-spam). I servizi di posta esaminano un account il cui tasso di email respinte raggiunge il 5% o il cui tasso di segnalazioni supera lo 0,1%, e Amazon SES può sospenderne uno al 10% o allo 0,5%: a quel punto ogni email inviata dal server fallisce. Entrambi i tassi sono nella scheda **Email respinte e segnalazioni di spam**, in **Impostazioni > Notifiche > E-mail** nell'Admin Dashboard.

- Email respinte: **Indirizzi rifiutati dal server di posta**, nella stessa pagina, elenca ogni indirizzo respinto, e il **Log email** di ogni progetto segna le email respinte. Togli quegli indirizzi dagli iscritti alle pagine di stato e dai metodi di notifica.
- Segnalazioni di spam: invia le email delle pagine di stato solo agli iscritti che le hanno chieste, e mantieni l'annullamento dell'iscrizione a portata di un clic.

I tassi contano solo gli eventi che il server ha accettato. Una richiesta POST che ha rifiutato, e un evento che non è riuscito a salvare, sono nel log dell'app:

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

## Visto dall'host e dal cluster

OneUptime si controlla dall'interno, quindi non può vedere un suo container che continua a riavviarsi, il disco del server che si riempie o un pod che non si avvia mai. Il doctor pianificato li controlla dall'esterno, e riporta ciò che trova a Integrità di OneUptime: in **Visto dall'host** su Docker Compose, e **Visto dal cluster** su Kubernetes, ciascuno con l'ora del suo ultimo rapporto. Una rilevazione da correggere viene comunicata una volta agli amministratori principali, come le rilevazioni di OneUptime stesso. Un rapporto contiene le parole e la soluzione di ogni rilevazione, e mai una riga di log o un'impostazione.

- Su Docker Compose, `npm start` pianifica `npm run doctor -- --report` ogni 15 minuti, con un timer systemd, o una riga cron dove non può usare systemd. `DOCTOR_SCHEDULE` in `config.env` dice ogni quanto: `5m`, `10m`, `15m`, `30m` o `1h`, oppure `off`.
- Su Kubernetes, il CronJob doctor del chart Helm esegue `diagnose.sh` nel namespace di OneUptime ogni 15 minuti. Il suo ruolo legge lì i pod, gli eventi, i Job, i Deployment, le volume claim e gli autoscaler di OneUptime, e né un segreto, né un log, né una shell. `doctor.schedule.everyMinutes` nei tuoi valori Helm dice ogni quanto, e `doctor.schedule.enabled: false` lo disattiva.

### Visto dall'host o dal cluster

Ogni rilevazione riporta ciò che ha trovato il doctor, e la sua soluzione. Un controllo che non è stato possibile eseguire è elencato sotto, con il motivo e ciò che occorre fare. Quando il doctor non ha potuto controllare nulla, la rilevazione è questa, con il motivo e ciò che gli serve. Esegui il doctor per vederle per intero:

:::tabs
@tab Docker Compose
```bash
npm run doctor
```

Correggi ciò che dice. Il rapporto successivo tralascia ciò che è corretto, e la rilevazione scompare.
@tab Kubernetes
```bash
curl -fsSL http://oneuptime.example.com/install/diagnose -o diagnose.sh
bash diagnose.sh
```

Correggi ciò che dice. Il rapporto successivo del CronJob tralascia ciò che è corretto, e la rilevazione scompare.
:::

### Nessun rapporto dal doctor pianificato

Integrità di OneUptime lo dice quando non arriva nessun rapporto per il doppio dell'intervallo pianificato: ciò che solo l'host o il cluster vede non viene controllato finché non ne arriva uno.

:::tabs
@tab Docker Compose
Verifica se la pianificazione viene eseguita, e perché un'esecuzione non ha inviato il rapporto:

```bash
systemctl status oneuptime-doctor.timer
journalctl -u oneuptime-doctor.service -n 50
npm run doctor -- --report
```

Senza systemd, `crontab -l` mostra la sua riga, oppure `/etc/cron.d/oneuptime-doctor` come root. `npm start` ripristina la pianificazione. Per fermarla, imposta `DOCTOR_SCHEDULE=off` in `config.env` ed esegui `npm start`.
@tab Kubernetes
Guarda le ultime esecuzioni del CronJob, e leggi il log di una di esse:

```bash
kubectl get cronjob,jobs -l app.kubernetes.io/component=doctor
kubectl logs job/<job>
```

Un Job fallito dice perché nel suo log. Mentre OneUptime viene installato o aggiornato, un'esecuzione che non lo trova ancora pronto termina senza errore, e la successiva controlla di nuovo. Kubernetes elimina un Job fallito un giorno dopo la sua fine.

Per fermarlo, imposta `doctor.schedule.enabled` a `false` nei tuoi valori Helm ed esegui `helm upgrade`. Integrità di OneUptime smette di attendere i suoi rapporti 7 giorni dopo l'ultimo.
:::

## Controlli che non è stato possibile eseguire

OneUptime dice quando non è riuscito a leggere ciò che controlla, invece di dichiararlo in salute: gli orologi dei suoi archivi di dati, se rifiuta la telemetria, o se `ENCRYPTION_SECRET` è la chiave con cui è stato cifrato il database. Il motivo è nel log dell'app, su una riga che nomina `AdminHealth`. Il più delle volte un archivio di dati non ha risposto: sistema prima quel risultato. Poi scegli **Ricontrolla**.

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

## Risultati con una guida tutta loro

Questi risultati rimandano alla guida che li tratta, per Docker Compose e Kubernetes:

| Risultato | Guida |
| --- | --- |
| Migrazioni del database fallite o ancora in corso, e un aggiornamento che si è fermato | [Eseguire di nuovo le migrazioni](/docs/installation/upgrading#eseguire-di-nuovo-le-migrazioni) |
| Job in background, worker delle code, job pianificati e i controlli di OneUptime stesso | [Quando nessun server elabora le code](/docs/self-hosted/architecture#quando-nessun-server-elabora-le-code) |
| Job in background che continuano a fallire | [Quando i job in background continuano a fallire](/docs/self-hosted/architecture#quando-i-job-in-background-continuano-a-fallire) |
| Job pianificati che non vengono eseguiti, continuano a fallire o vengono saltati | [Quando un job pianificato si ferma o continua a fallire](/docs/self-hosted/architecture#quando-un-job-pianificato-si-ferma-o-continua-a-fallire) |
| Riavvii dei processi, memoria, event loop e processi mancanti | [Quando un processo continua a riavviarsi](/docs/self-hosted/architecture#quando-un-processo-continua-a-riavviarsi) |
| Versioni miste, impostazioni che differiscono tra i pod, e la release di una sonda globale | [Quando parti di OneUptime eseguono release o impostazioni diverse](/docs/self-hosted/architecture#quando-parti-di-oneuptime-eseguono-release-o-impostazioni-diverse) |
| Runner globali | [Quando un Runner globale smette di inviare heartbeat](/docs/runbooks/agents#quando-un-runner-globale-smette-di-inviare-heartbeat) |
| Inserimenti rifiutati da ClickHouse, tabelle in sola lettura, Keeper e inserimenti distribuiti | [Quando ClickHouse rifiuta la telemetria](/docs/self-hosted/clickhouse-disk#quando-clickhouse-rifiuta-la-telemetria) |
| Telemetria oltre la sua conservazione | [Telemetria oltre la sua conservazione](/docs/self-hosted/clickhouse-disk#telemetria-oltre-la-sua-conservazione) |
| Disco di ClickHouse che secondo le previsioni si riempirà | [Quando si riempie](/docs/self-hosted/clickhouse-disk#quando-si-riempie) |
| Heartbeat | [Sorvegliare OneUptime dall'esterno](/docs/installation/docker-compose#sorvegliare-oneuptime-dallesterno), su [Kubernetes](/docs/installation/kubernetes#sorvegliare-oneuptime-dallesterno) |
| Mancata ricezione, e telemetria persa | [Quando OneUptime non riceve dati](/docs/monitor/when-oneuptime-is-not-receiving) |
| Sonde globali in ritardo, e pianificazione delle sonde | [Una sonda è in ritardo](/docs/probe/custom-probe#una-sonda-è-in-ritardo) |
| L'indirizzo, e il certificato che le persone vi ricevono | [Attivare HTTPS](/docs/installation/self-hosting-guide#attivare-https) |
| DNS e rete | [Altre connessioni in uscita](/docs/self-hosted/private-network-access#altre-connessioni-in-uscita) |
| Segreto di cifratura | [Quando ENCRYPTION_SECRET non corrisponde al database](/docs/self-hosted/secrets#quando-encryption_secret-non-corrisponde-al-database), e [Ruotare ENCRYPTION_SECRET](/docs/self-hosted/secrets#ruotare-encryption_secret) per quello fornito con OneUptime |
| Registrazione delle sonde globali | [REGISTER_PROBE_KEY](/docs/self-hosted/secrets#register_probe_key) |
| Chiave del cluster | [ONEUPTIME_SECRET](/docs/self-hosted/secrets#oneuptime_secret) |
| Password degli archivi di dati | [Password degli archivi di dati](/docs/self-hosted/secrets#password-degli-archivi-di-dati) |
| Email in arrivo | [Configura OneUptime](/docs/self-hosted/sendgrid-inbound-email#configura-oneuptime) |
| Callback di Twilio rifiutati | [Configurare l'accesso alla rete](/docs/self-hosted/twilio-integration#3-configurare-laccesso-alla-rete) |
| Callback di Twilio che non raggiungono questo server | [Pubblicare i callback da un'installazione privata](/docs/self-hosted/twilio-integration#pubblicare-i-callback-da-uninstallazione-privata) |
| Chart Helm, su Kubernetes | [Di cosa avvisa il chart](/docs/installation/kubernetes#di-cosa-avvisa-il-chart) |
| Scritture della telemetria | [Impostazioni il cui valore predefinito è cambiato](/docs/installation/upgrading#impostazioni-il-cui-valore-predefinito-è-cambiato) |
| La versione, un aggiornamento in corso e un database migrato da una versione più recente | [Aggiornamento](/docs/installation/upgrading), sull'avvio rapido autonomo [Aggiornare l'avvio rapido](/docs/installation/docker-compose#aggiornare-lavvio-rapido) |
| Versioni degli archivi di dati: più vecchie di quelle su cui gira OneUptime, a fine vita, o più recenti di quelle su cui OneUptime è testato | [Versioni dei datastore](/docs/installation/upgrading#versioni-dei-datastore) |
