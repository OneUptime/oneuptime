# Ripristino di emergenza

Che cosa perdi con un disco, un volume o un intero server, quanti dati può perdere ciascun modo di fare il backup, quanto dura un ripristino, e come verificare che i tuoi backup si ripristinino prima che ti servano. I comandi sono quelli di OneUptime 18.4, dei suoi script e del suo chart Helm.

:::cards
- [Che cosa contiene ogni volume](#che-cosa-contiene-ogni-volume): Che cosa costa perderlo, come recuperarlo e se OneUptime te lo dice.
- [Quanto può perdere un backup](#quanto-può-perdere-un-backup): Il punto di ripristino e un tempo di ripristino indicativo di ciascun modo di fare il backup.
- [Provare un ripristino](#provare-un-ripristino): Ripristinare un backup dove non sostituisce nulla, controllarlo e misurarne il tempo.
- [Tenere queste cose fuori dal server](#tenere-queste-cose-fuori-dal-server): I backup, le chiavi e la licenza.
- [Quando attivare VALKEY_APPEND_ONLY](#quando-attivare-valkey_append_only): Di rado, e solo dove è in funzione un Valkey. Un suo riavvio non perde alcun lavoro in coda.
:::

## Che cosa contiene ogni volume

OneUptime tiene i suoi dati in due datastore. PostgreSQL contiene tutto ciò che hai configurato: perdilo senza un backup, e ricominci da zero. ClickHouse contiene la telemetria, senza la quale OneUptime può funzionare. Dove è in funzione anche un Valkey, come su Kubernetes, contiene cache, contatori e lock, che OneUptime ricrea.

### Volumi su Docker Compose

Docker Compose tiene ogni datastore in un volume Docker che prende il nome dal progetto: `oneuptime_` e il nome del volume, a meno che tu non abbia cambiato `COMPOSE_PROJECT_NAME`. `docker volume ls` li elenca.

| Volume | Che cosa contiene | Che cosa costa perderlo | Come recuperarlo | OneUptime te lo dice? |
| --- | --- | --- | --- | --- |
| `oneuptime_postgres` | Tutto ciò che hai configurato: progetti, monitor, incidenti, policy di reperibilità, pagine di stato, utenti, file caricati e le impostazioni del server stesso. | Tutto. OneUptime riparte come un server nuovo, senza account. | Ripristina l'ultimo backup con `npm run restore` (vedi [Backup e ripristino](/docs/installation/docker-compose#backup-e-ripristino)), o quello dell'Enterprise Edition (vedi [Ripristinare un backup](/docs/installation/backups#ripristinare-un-backup)). | No: mostra la sua pagina di registrazione, come fa un server nuovo. Finché PostgreSQL non risponde, **Integrità di OneUptime** elenca **PostgreSQL** (`postgres`). |
| `oneuptime_postgres-17` | I dati di PostgreSQL 17, dopo che `npm run upgrade-postgres` vi ha spostato tutto ciò che conteneva `oneuptime_postgres`: `config.env` indica allora `POSTGRES_VOLUME=postgres-17`. | Tutto, come avrebbe fatto perdere `oneuptime_postgres` prima dello spostamento. Finché non rimuovi `oneuptime_postgres`, quest'ultimo conserva i dati di prima dello spostamento, senza ciò che è stato scritto dopo. | Ripristina l'ultimo backup con `npm run restore`, come per `oneuptime_postgres`. | No, come per `oneuptime_postgres`. |
| `oneuptime_clickhouse` | Log, metriche, tracce, eccezioni e log dei monitor, e i metadati delle tabelle in ClickHouse Keeper, che servono a ClickHouse per scriverci. | La cronologia della telemetria. OneUptime crea tabelle vuote all'avvio, e da lì in poi conserva la nuova telemetria. | Ripristina un backup di ClickHouse (vedi [Ripristinare ClickHouse sul nuovo server](/docs/installation/move#ripristinare-clickhouse-sul-nuovo-server)), oppure parti con tabelle vuote. | No. Finché ClickHouse non risponde: **ClickHouse** (`clickhouse`). Quando il suo disco si riempie: **Disco ClickHouse** (`clickhouse-disk`). |
| `oneuptime_valkey` | Niente, salvo che sia in funzione un Valkey, con `ha` in `COMPOSE_PROFILES`, e `VALKEY_APPEND_ONLY=yes`: in quel caso la cache di OneUptime. | Al massimo contatori come quelli dei limiti di frequenza: i job in attesa di esecuzione, e tutto il resto che non deve andare perso, sono in PostgreSQL. | Niente da ripristinare. OneUptime riempie di nuovo la sua cache. | No. Finché Valkey non risponde: **Valkey** (`valkey`). Quando non riesce a scrivere sul volume: **Persistenza Valkey** (`valkey-persistence-failed`). |
| `oneuptime_clamav` | Le firme antimalware di ClamAV, quando `COMPOSE_PROFILES=clamav` lo esegue. | Un nuovo download delle firme. I caricamenti vengono rifiutati finché ClamAV non risponde. | Niente da ripristinare: ClamAV le scarica all'avvio. | No. |
| `oneuptime_sip-voice-gateway-voices` | Le voci Piper messe al suo interno per il SIP Voice Gateway, quando `COMPOSE_PROFILES=sip-voice-gateway` lo esegue. | Quelle voci. Il gateway pronuncia le sue chiamate con eSpeak-NG, incluso nella sua immagine, finché non vengono rimesse al suo interno. | Rimetti al suo interno i file `.onnx` di Piper e i relativi file `.onnx.json` (vedi [SMS e chiamate in rete isolata](/docs/self-hosted/air-gapped-sms-and-calls)). | No. |
| `oneuptime_telemetry-wal` | I log, le metriche e le tracce che l'app ha accettato e non ha ancora scritto in ClickHouse, quelli di ogni container dell'app in una cartella propria. È vuoto, tranne quando ClickHouse non è disponibile o è occupato. | Quella telemetria, anche se ai suoi mittenti è stato detto che era stata ricevuta. Finché ClickHouse risponde, niente: l'app scrive in ClickHouse ciò che accetta entro pochi secondi. | Niente da ripristinare: Docker ricrea il volume al prossimo `npm start`. Un container che si avvia scrive in ClickHouse ciò che vi hanno lasciato i container che si sono fermati. | No. Finché ClickHouse non risponde: **ClickHouse** (`clickhouse`). |
| `oneuptime_browser-runner-key` | La chiave con cui `probe-1` e `browser-runner` si riconoscono, creata di nuovo a ogni avvio. | Niente. | Niente da ripristinare. | No. |

Senza Valkey, l'`app` tiene nella propria memoria ciò che terrebbe Valkey. Quando si ferma lo scrive in PostgreSQL, quindi riavviando o aggiornando OneUptime non si perde nulla. Se viene terminata di colpo o il suo server si guasta, tutti quelli che stava per avvisare vengono avvisati lo stesso: si perdono solo gli ultimi secondi di alcuni conteggi, e chi stava accedendo in quel momento ricomincia. Se in seguito dai a OneUptime un Valkey, o lo disattivi di nuovo, anche i conteggi si spostano, e ciò che non deve andare perso resta in PostgreSQL.

Due cose nella cartella `oneuptime` contano altrettanto:

- **`config.env`** contiene `ENCRYPTION_SECRET` e le altre chiavi, a meno che OneUptime non ne legga una da un file, come quello che indica `ENCRYPTION_SECRET_FILE`: quel file conta altrettanto. OneUptime non si avvia su un database cifrato con un altro `ENCRYPTION_SECRET`, e il suo log e `npm run doctor` dicono perché. Su un database di prima che OneUptime controllasse la sua chiave, si avvia, le credenziali che conserva risultano vuote, gli accessi con password falliscono, e **Integrità di OneUptime** elenca **Segreto di crittografia** (`encryption-secret-mismatch`). Vedi [Segreti](/docs/self-hosted/secrets).
- **`Backups`** contiene i backup che crea `npm run backup`. Un disco che si guasta se li porta via, a meno che non siano stati copiati fuori dal server.

### Volumi su Kubernetes

Il chart tiene ogni datastore su un PersistentVolumeClaim, dove `<release>` è il nome della tua release. `kubectl get pvc -n <namespace>` li elenca.

| Volume | Che cosa contiene | Che cosa costa perderlo | Come recuperarlo | OneUptime te lo dice? |
| --- | --- | --- | --- | --- |
| `data-<release>-postgresql-0` | Il PostgreSQL integrato: tutto ciò che hai configurato, come su Docker Compose. | Tutto. OneUptime riparte come un server nuovo, senza account. | Ripristina l'ultimo backup: lo snapshot del volume del tuo cloud, un dump (vedi [Ripristinare il PostgreSQL integrato da un dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump)), o il backup dell'Enterprise Edition (vedi [Ripristinare un backup](/docs/installation/backups#ripristinare-un-backup)). | No, come su Docker Compose. Finché PostgreSQL non risponde: **PostgreSQL** (`postgres`). |
| `data-<release>-clickhouse-shard0-0` | Il ClickHouse integrato: la telemetria, e i metadati delle tabelle nel suo Keeper. | La cronologia della telemetria. | Ripristina un backup di ClickHouse: quello dell'Enterprise Edition, o quello di ClickHouse stesso (vedi [Ripristinare ClickHouse su Kubernetes](/docs/installation/move#ripristinare-clickhouse-su-kubernetes)). Oppure parti con tabelle vuote, che il Job migrate crea al successivo `helm upgrade`. | No. Finché ClickHouse non risponde: **ClickHouse** (`clickhouse`). Quando il suo disco si riempie: **Disco ClickHouse** (`clickhouse-disk`). |
| `data-<release>-valkey-0` | Solo con `valkey.master.persistence.enabled`: la cache di OneUptime. | Al massimo contatori come quelli dei limiti di frequenza: i job in attesa di esecuzione, e tutto il resto che non deve andare perso, sono in PostgreSQL. | Niente da ripristinare. | No. Finché non risponde: **Valkey** (`valkey`). |
| `<release>-postgresql-cnpg-1`, `-2`, `-3` | Con CloudNativePG: una copia di PostgreSQL per ogni istanza. | Uno: niente, perché gli altri contengono gli stessi dati. Perdere quello del primario può far perdere le ultime scritture che gli standby non avevano ancora ricevuto. Tutti: tutto. | Uno: CloudNativePG ricostruisce l'istanza dagli altri. Tutti: ripristina uno snapshot del volume (vedi [Ripristinare il cluster CloudNativePG da uno snapshot del volume](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot)). | No. Finché PostgreSQL non risponde: **PostgreSQL** (`postgres`). |
| `data-volume-template-chi-…`, uno per ogni replica di ClickHouse | Con l'operatore Altinity: una copia della telemetria per ogni replica. | Uno: niente, finché l'altra replica contiene gli stessi dati. Tutti: la cronologia della telemetria. | Uno: quando la replica gira su un nuovo volume, controlla in **Integrità di OneUptime > ClickHouse** che si sia rimessa in pari. Tutti: come per il ClickHouse integrato. | **Integrità di OneUptime > ClickHouse** elenca una replica in ritardo o mancante (Enterprise Edition). |
| `data-<release>-clickhouse-keeper-0`, `-1`, `-2` | Con l'operatore Altinity: ClickHouse Keeper, che conserva i metadati delle tabelle replicate. | Uno: niente, perché gli altri due sono ancora d'accordo. Più di uno: le tabelle di ClickHouse possono passare in sola lettura, e la nuova telemetria non viene salvata. | Uno: quello nuovo si rimette in pari dagli altri due. Più di uno: quando Keeper è in esecuzione, esegui [`SYSTEM RESTORE REPLICA`](https://clickhouse.com/docs/sql-reference/statements/system#restore-replica) su ogni tabella in sola lettura. | **Integrità di OneUptime > ClickHouse** mostra le repliche in sola lettura e la connessione a Keeper (Enterprise Edition). |

Le chiavi non stanno su un volume: il chart le tiene nel Secret `<release>-secrets`, a meno che tu non le imposti nei tuoi valori. `helm uninstall` lascia al loro posto quel Secret e i volumi, ed eliminare il namespace li elimina entrambi. Tieni una copia delle chiavi fuori dal cluster: vedi [Conservare le chiavi](/docs/installation/kubernetes#conservare-le-chiavi).

Neanche la telemetria che i pod dell'app e dell'ingest hanno accettato e non hanno ancora scritto in ClickHouse sta su un volume: i pod di un Deployment non conservano alcun disco. Quando un pod si ferma mentre ClickHouse non è disponibile, passa quelle righe a un altro pod del suo Deployment, che le tiene nel proprio log e le scrive in ClickHouse appena può. Un pod che si ferma quando non ce n'è un altro in esecuzione, o che viene fermato prima di aver finito, le perde.

## Quanto può perdere un backup

Un ripristino riporta il momento in cui è stato fatto il suo backup, e perde ciò che è stato scritto dopo: il tempo tra due backup è quanto puoi perdere, il tuo punto di ripristino. Quanto dura un ripristino, il tuo tempo di ripristino, dipende dalla dimensione dei dati e dai tuoi dischi.

| Come fai il backup | Punto di ripristino: che cosa può perdere un ripristino | Tempo di ripristino, indicativo |
| --- | --- | --- |
| `npm run backup`, ogni notte (Docker Compose) | Fino a un giorno: viene eseguito alle 03:00, ora di questo server (`BACKUP_AT`). Solo PostgreSQL, a meno che tu non faccia anche il backup di ClickHouse. Quando il server va perso, restano solo i backup copiati fuori da esso. | La copia di ritorno, il ripristino di PostgreSQL (sotto), e qualche minuto per fermare OneUptime e riavviarlo. |
| I backup dell'Enterprise Edition | Fino al tempo tra due backup, da un'ora a una settimana (**Frequenza**), più il tempo che richiede un backup. | Il download del backup dal tuo storage, il ripristino di PostgreSQL (sotto), e il ripristino di ClickHouse, che ricopia il suo backup. |
| Gli snapshot dei volumi di CloudNativePG (Kubernetes) | Fino al tempo tra due snapshot: un giorno con la pianificazione in [Fare il backup dei tuoi dati](/docs/installation/kubernetes#fare-il-backup-dei-tuoi-dati). Solo PostgreSQL. | Di solito minuti, qualunque sia la dimensione: il volume del nuovo cluster viene creato dallo snapshot. |
| Gli snapshot dei volumi del tuo cloud | Fino al tempo tra due snapshot. | Di solito minuti, qualunque sia la dimensione: ogni volume viene creato dal suo snapshot. |
| Un dump del PostgreSQL integrato del chart, fatto a mano | Tutto ciò che è successo da quando ne hai fatto uno. | La copia di ritorno, il ripristino di PostgreSQL (sotto), e il tempo per fermare OneUptime e riavviarlo. |

Per avere un'idea, con `pg_restore` in un solo job, come lo esegue `npm run restore`, su un server cloud carico con storage SSD e PostgreSQL 15: le 1.200 tabelle di OneUptime e i loro 4.900 indici, senza righe, hanno richiesto un minuto e mezzo, e una tabella da 2,5 GB con tre indici, un dump da 370 MB, ha richiesto un minuto. Conta quindi qualche minuto, e circa mezzo minuto in più per ogni GB di database. Le tabelle con molti indici, e i dischi più lenti, richiedono più tempo. Su alcuni cloud, un volume creato da uno snapshot all'inizio legge lentamente, finché i suoi dati non sono stati prelevati dallo snapshot. I tuoi numeri vengono da una prova: vedi [Provare un ripristino](#provare-un-ripristino).

### Nessun ripristino point-in-time

Nessuna edizione di OneUptime ha il ripristino point-in-time. Ognuno dei modi qui sopra riporta il momento in cui è stato fatto il suo backup o il suo snapshot, mai un momento intermedio. Per ripristinare PostgreSQL a un momento qualsiasi, il suo write-ahead log deve essere archiviato man mano che viene scritto, cosa che OneUptime non configura:

- **Un tuo PostgreSQL**, con [pgBackRest](https://pgbackrest.org) o [WAL-G](https://github.com/wal-g/wal-g) che archiviano il suo write-ahead log su uno storage fuori dal suo server.
- **Un PostgreSQL gestito**, come Amazon RDS, Google Cloud SQL o Azure Database for PostgreSQL, che conserva il ripristino point-in-time per tutti i giorni che scegli. Vedi [Su un PostgreSQL gestito](/docs/installation/move#su-un-postgresql-gestito).
- **CloudNativePG con il [plugin Barman Cloud](https://cloudnative-pg.io/plugin-barman-cloud/)**, che archivia il write-ahead log su un object storage. Il chart non lo configura.

Nemmeno ClickHouse ha il ripristino point-in-time: un backup di ClickHouse è il momento in cui è stato fatto.

### PostgreSQL e ClickHouse vengono salvati in momenti diversi

`npm run backup` e l'Enterprise Edition fanno prima il backup di PostgreSQL, poi quello di ClickHouse. Il backup di PostgreSQL è il momento in cui è iniziato il suo dump. Il backup di ClickHouse inizia quando il dump è finito, ed è ogni tabella com'era quando ClickHouse l'ha letta. Quindi ClickHouse contiene un po' di più: la telemetria e i log dei monitor dei minuti che il dump ha richiesto, mezzo minuto per la tabella da 2,5 GB qui sopra. Gli snapshot di due volumi sono distanti quanto i momenti in cui sono stati fatti, a meno che il tuo storage non li faccia insieme. Docker Compose di solito tiene entrambi i volumi su un solo disco, e uno snapshot di quel disco li prende entrambi nello stesso momento.

Ripristinati insieme, i due continuano a funzionare insieme: la telemetria di quei minuti può nominare monitor, incidenti o servizi che il PostgreSQL ripristinato non ha. Se ripristini solo PostgreSQL, ClickHouse mantiene la telemetria scritta dopo il backup, per monitor e servizi che potrebbero non esistere più.

## Provare un ripristino

Finché un backup non è stato ripristinato, non sai se si può ripristinare. Ripristinane uno dove non sostituisce nulla, controlla che cosa contiene e misura quanto ci mette: quel tempo è la maggior parte del tuo tempo di ripristino. Fallo quando i tuoi backup sono in funzione, dopo ogni aggiornamento major, e ogni pochi mesi.

### Provare su Docker Compose

`npm run restore` ripristina in un database con un altro nome mentre OneUptime continua a funzionare sul proprio. Eseguilo senza `--with-clickhouse`, che sostituirebbe le tabelle di ClickHouse. Tra una prova e l'altra, `npm run backup -- --verify`, o `BACKUP_VERIFY=weekly` in `config.env`, ripristina il dump in un PostgreSQL temporaneo e dice se si ripristina: vedi [Controlla che un backup si ripristini](/docs/installation/docker-compose#controlla-che-un-backup-si-ripristini).

:::steps
#### Puntare il ripristino a un database temporaneo

In `config.env`, imposta `DATABASE_RESTORE_NAME` su un database che non esiste:

```bash title="config.env"
DATABASE_RESTORE_NAME=oneuptimedb_rehearsal
```

#### Ripristinarci il backup più recente

```bash
time npm run restore
```

Prima che chieda conferma, controlla che indichi `oneuptimedb_rehearsal` come database di destinazione. Controlla che `ENCRYPTION_SECRET` in `config.env` sia la chiave con cui è stato fatto il backup (con `ENCRYPTION_SECRET_FILE` impostato non può farlo, e lo dice), ripristina il backup in `oneuptimedb_rehearsal` e lascia OneUptime in esecuzione. Per provare la copia che ha lasciato il server, mettila prima nella cartella `Backups`, e indicala: `npm run restore -- db-<date>T<time>Z-v<version>.backup`.

#### Controllare che cosa contiene il database temporaneo

```bash
echo 'SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d oneuptimedb_rehearsal'
```

I conteggi sono quelli del giorno in cui è stato fatto il backup.

#### Eliminare il database temporaneo

```bash
echo 'DROP DATABASE "oneuptimedb_rehearsal"' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d postgres'
```

Poi reimposta `DATABASE_RESTORE_NAME` in `config.env` su `oneuptimedb`, o sul tuo `DATABASE_NAME` se l'hai cambiato.
:::

Una volta all'anno, prova la perdita dell'intero server: su un altro server, segui [Da Docker Compose a Docker Compose](/docs/installation/move#da-docker-compose-a-docker-compose) con solo ciò che tieni fuori dal server.

### Provare i backup dell'Enterprise Edition

Prova su un'installazione di staging, mai in produzione: un ripristino sostituisce i dati dell'installazione su cui viene eseguito. Lo staging ripristina il backup da uno storage tutto suo, quindi mantiene le proprie impostazioni di backup e non esegue mai backup nel tuo storage di produzione. Tra una prova e l'altra, la [prova di ripristino](/docs/installation/backups#prove-di-ripristino) settimanale ripristina il backup più recente in database temporanei accanto a quelli in uso, e Configurazione del server mostra quando una è riuscita l'ultima volta.

:::steps
#### Copiare un backup su uno storage tutto suo

Scegli un backup in produzione, per esempio il più recente in **Impostazioni → Backup**, e copia la sua cartella, `oneuptime/backups/<backup>/` con tutto ciò che contiene, dalla tua destinazione a un bucket o container non usato per nient'altro, allo stesso percorso. L'installazione di staging legge e scrive allora lì, mai nei tuoi backup di produzione.

#### Installare un OneUptime di staging

Installa l'Enterprise Edition su un altro server o cluster, alla versione che ha fatto il backup o a una più recente, con l'`ENCRYPTION_SECRET` della produzione (vedi [Trasferire OneUptime](/docs/installation/move)). Un ripristino non richiede una licenza, quindi anche una nuova installazione nel suo periodo di prova può ripristinare.

#### Ripristinare il backup sullo staging

In **Impostazioni → Backup** sullo staging, configura come destinazione il suo bucket dedicato. Il backup vi è elencato: ripristinalo come dice [Ripristinare un backup](/docs/installation/backups#ripristinare-un-backup), e annota quanto ci mette.

#### Controllare lo staging, poi rimuoverlo

Accedi con un account della produzione, trova i tuoi monitor e apri **Integrità di OneUptime**: non elenca alcun problema **Segreto di crittografia**. Il ripristino ha mantenuto le impostazioni di backup proprie dello staging, quindi lo staging non ha mai eseguito backup nel tuo storage di produzione. Disinstallalo, ed elimina il suo bucket.
:::

### Provare su Kubernetes

- **Il PostgreSQL integrato:** ripristina un dump in un nuovo database accanto a quello di OneUptime, che continua a funzionare: esegui i passaggi 2 e 3 di [Ripristinare il PostgreSQL integrato da un dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump), controlla le righe, poi elimina il nuovo database.
- **CloudNativePG:** ripristina uno snapshot del volume in un cluster tutto suo, accanto a quello di OneUptime: esegui i passaggi 1 e 2 di [Ripristinare il cluster CloudNativePG da uno snapshot del volume](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot), confronta i suoi dati con quelli di OneUptime, poi elimina quel cluster: `kubectl delete cluster <release>-postgresql-check -n <namespace>`.

## Tenere queste cose fuori dal server

Una copia sul disco del server stesso si perde con quel disco. Tieni queste cose da un'altra parte, come un'altra regione o un altro account cloud:

- **I backup.** Su Docker Compose, `BACKUP_OFFSITE_DESTINATION` copia ognuno fuori dal server: vedi [Copia i backup fuori dal server](/docs/installation/docker-compose#copia-i-backup-fuori-dal-server). L'Enterprise Edition scrive i suoi backup sullo storage che scegli: scegli uno storage che non sia sullo stesso server o cluster. Tieni gli snapshot del tuo cloud in un'altra regione o in un altro account, dove il tuo cloud lo consente.
- **Le chiavi.** Su Docker Compose, `config.env`: `BACKUP_OFFSITE_INCLUDE_CONFIG=true` lo copia accanto a ogni backup, cifrato con una passphrase che tieni altrove, come in un gestore di password. Una chiave che OneUptime legge da un file (vedi [Leggere i segreti dai file](/docs/self-hosted/hardening#leggere-i-segreti-dai-file)) non è in quella copia: conserva anche il file. Su Kubernetes, i tuoi valori e il Secret `<release>-secrets`: vedi [Copiare i valori e le chiavi](/docs/installation/move#copiare-i-valori-e-le-chiavi). Senza `ENCRYPTION_SECRET`, OneUptime non si avvia su un database ripristinato.
- **La destinazione dei backup.** Nell'Enterprise Edition, il bucket, la sua regione o il suo endpoint, e una chiave che possa leggerlo. OneUptime li conserva nel database che i backup ripristinano, quindi una nuova installazione deve averli da un'altra parte per trovare i backup.
- **La licenza.** Conserva la tua chiave di licenza: un database ripristinato riporta la sua licenza, e uno nuovo e vuoto ha bisogno della chiave per attivarsi. Un token di licenza offline funziona solo sull'installazione per cui è stato emesso. Vedi [Licenze](/docs/self-hosted/enterprise#licenze).

### Continuità della licenza Enterprise offline durante un ripristino di emergenza

L'`instanceId` di un'installazione Enterprise si trova in PostgreSQL (`GlobalConfig`), e ogni token di licenza offline firmato è legato a quell'`instanceId`:

- Ripristino a freddo (backup o snapshot di PostgreSQL): ripristinare PostgreSQL su un server o un cluster sostitutivo ripristina l'`instanceId` originale. Il token di licenza offline di produzione (che sia ripristinato in PostgreSQL o montato tramite `enterpriseLicense.offlineToken.existingSecret` / `ENTERPRISE_LICENSE_TOKEN_FILE`) resta valido subito dopo il ripristino.
- Warm standby (database PostgreSQL separato e vuoto): uno standby inizializzato da zero genera un `instanceId` diverso. Dai a un warm standby un proprio token offline se è in funzione prima del failover, oppure puntalo a una copia replicata o ripristinata del PostgreSQL di produzione, così eredita l'`instanceId` di produzione quando viene promosso.
- Vedi [Licenze offline dichiarative con GitOps](/docs/self-hosted/enterprise#licenze-offline-dichiarative-con-gitops) per la rotazione del Secret Kubernetes e per i token non di produzione.

## Quando attivare VALKEY_APPEND_ONLY

Di rado, e solo dove è in funzione un Valkey: su Kubernetes, o su Docker Compose con `ha` in `COMPOSE_PROFILES`. Senza, l'impostazione non fa nulla. Valkey contiene la cache di OneUptime, oltre a contatori e lock di breve durata. Così com'è fornito non conserva nulla su disco, quindi un riavvio, per un riavvio del server, un aggiornamento della sua immagine o un crash, lo svuota, e OneUptime lo riempie di nuovo man mano. I job in attesa di esecuzione sono in PostgreSQL, quindi nessuno va perso.

Attivalo per conservare i contatori, come quelli dei limiti di frequenza, dopo un riavvio. Con Docker Compose, impostalo in `config.env`, poi esegui `npm start`:

```bash title="config.env"
VALKEY_APPEND_ONLY=yes
```

Valkey scrive allora un file append-only nel suo volume, con al massimo un secondo di ritardo, che occupa spazio su disco fino a circa `VALKEY_MAX_MEMORY`, e memoria per la copia che crea quando riscrive il file. Su Kubernetes, `valkey.master.persistence.enabled: true` fa lo stesso.

Quando Valkey non riesce a scrivere il suo file, **Integrità di OneUptime** elenca **Persistenza Valkey** (`valkey-persistence-failed`).

## Passaggi successivi

:::cards
- [Backup e ripristino](/docs/installation/docker-compose#backup-e-ripristino): `npm run backup` e `npm run restore` su Docker Compose.
- [Backup](/docs/installation/backups): I backup dell'Enterprise Edition, pianificati, su uno storage di tua proprietà.
- [Trasferire OneUptime](/docs/installation/move): Ripristinare un'installazione su un nuovo server o cluster.
:::
