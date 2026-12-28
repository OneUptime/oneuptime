# Collegare un database

Osservabilità dei dati legge ogni database con un utente che legge solo il suo catalogo: quali tabelle e viste contiene, le loro colonne, righe e dimensioni, e quando sono cambiate. Questa pagina indica il minimo che serve a ogni motore, come tenere la stringa di connessione all'interno della tua rete con una sonda o con il Database Agent che esegui già, e come modificare, rimuovere o eliminare un database in seguito.

## Prima di iniziare

- **Un ruolo che può collegare i database**: Proprietario del progetto, Amministratore del progetto o Amministratore della telemetria.
- **Un utente di sola lettura**, creato con le istruzioni qui sotto. I controlli che aggiungerai in seguito leggono righe delle tabelle che controllano, quindi concedi all'utente `SELECT` su quelle tabelle solo quando ne aggiungi uno.

## Scegliere chi si collega

In **Osservabilità dei dati > Database**, scegli **Collega un database**, poi:

- **OneUptime si collega**: incolla una stringa di connessione. Viene salvata cifrata, usata solo dai worker di OneUptime e non viene mai più mostrata.
- **Una sonda nella mia rete si collega**: scegli una delle tue sonde e indica la variabile d'ambiente sulla sonda che contiene la stringa di connessione, ad esempio `ORDERS_DB_URL`. La stringa di connessione non lascia mai la tua rete. Vedi [Sonde personalizzate](/docs/probe/custom-probe).
- **Il mio Database Agent si collega**: scegli il server di database accanto al quale è già in esecuzione il suo [Database Agent](/docs/telemetry/databases) e indica il database da leggere su quel server (oppure lascia vuoto il nome del database su MySQL e MariaDB per monitorare ogni database che il suo utente può leggere). L'agente lo legge con utenti del proprio ambiente, quindi in OneUptime non viene salvato alcun utente. Vedi [Tramite un Database Agent](#tramite-un-database-agent).

Anche un database già collegato per Sicurezza dei dati viene sorvegliato, senza nulla da collegare, e così ogni dataset BigQuery trovato dalla tua [connessione cloud](/docs/telemetry/cloud-accounts).

## Database che potresti collegare

**Database che potresti collegare**, in **Database**, elenca ciò che il tuo progetto già conosce e nessuno ha collegato: database con cui parlano i tuoi trace, database nei tuoi account cloud e database che Database Monitoring sorveglia. **Collega** avvia il modulo a partire da ciò che si sa di ciascuno, con una stringa di connessione da compilare. **Nascondi** impedisce che uno ricompaia. Non si legge nulla finché non lo colleghi.

## Tramite un Database Agent

Un Database Agent raggiunge già il suo server di database e ne invia le metriche. Può leggere anche i database PostgreSQL, MySQL e MariaDB di quel server per Osservabilità dei dati, una volta che il suo responsabile lo attiva: aggiungi `ONEUPTIME_DATA_OBSERVABILITY=true` al `.env` dell'agente ed esegui `docker compose up -d`. Fino ad allora, l'agente compare con **Osservabilità dei dati disattivata** e un database collegato tramite esso indica cosa fare.

OneUptime dice all'agente quale database leggere (oppure ogni database non di sistema accessibile su un server MySQL o MariaDB quando non è indicato alcun database) e quali controlli sono in scadenza, ciascuno con il suo tipo e la tabella e le colonne che legge. Non invia mai un'istruzione né un utente. L'agente costruisce da sé ogni istruzione, a partire dalle stesse forme fisse usate dai collector di OneUptime, ed esegue ciascuna in una transazione di sola lettura con un limite di 30 secondi. Esegue un controllo solo quando ogni tabella e colonna che nomina si trova nel catalogo appena letto, associa come parametro ogni valore con cui il controllo confronta e restituisce un numero per controllo, mai una riga. I controlli **SQL personalizzato** e **Righe in errore** vengono eseguiti solo dove il responsabile dell'agente imposta `ONEUPTIME_DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL=true`; altrove lo segnalano, e tutti gli altri controlli vengono eseguiti.

L'agente legge il catalogo con `ONEUPTIME_DATA_OBSERVABILITY_DATABASE_USERNAME`, oppure con l'utente del collector, ed esegue i controlli con `ONEUPTIME_DATA_OBSERVABILITY_CHECKS_USERNAME`, oppure con l'utente del catalogo: concedi a ciascuno solo ciò che le schede qui sotto elencano per esso. Il README dell'agente elenca ogni variabile.

## Un utente di sola lettura, per motore

:::tabs
@tab PostgreSQL
```sql
CREATE ROLE oneuptime_reader LOGIN PASSWORD '...';
GRANT CONNECT ON DATABASE orders TO oneuptime_reader;
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
```

Richiede PostgreSQL 10 o versioni successive. La stringa di connessione: `postgres://oneuptime_reader:...@orders-db.internal:5432/orders?sslmode=require`. OneUptime legge `pg_class`, `pg_stat_user_tables` e `pg_attribute`: una tabella è cambiata quando si sono mossi i suoi contatori di inserimenti, aggiornamenti o eliminazioni, ed è stata letta quando si sono mossi i suoi contatori di scansioni.
@tab MySQL and MariaDB
```sql
CREATE USER 'oneuptime_reader'@'%' IDENTIFIED BY '...';
GRANT SHOW VIEW, REFERENCES ON orders.* TO 'oneuptime_reader'@'%';
GRANT SELECT ON performance_schema.table_io_waits_summary_by_table TO 'oneuptime_reader'@'%';
```

Richiede MySQL 5.7 o versioni successive, oppure MariaDB 10.1 o versioni successive. `performance_schema` permette a OneUptime di vedere scritture e letture tra una raccolta e l'altra; senza di esso, `information_schema.TABLES` indica comunque quando ogni tabella è cambiata l'ultima volta. Indica un database per monitorare solo quello, oppure omettilo (e concedi i privilegi su `*.*` invece di `orders.*`) per monitorare ogni database che l'utente può leggere tranne quelli del server.
@tab SQL Server
```sql
CREATE LOGIN oneuptime_reader WITH PASSWORD = '...';
CREATE USER oneuptime_reader FOR LOGIN oneuptime_reader;
GRANT VIEW DEFINITION TO oneuptime_reader;
GRANT VIEW DATABASE STATE TO oneuptime_reader;
```

`VIEW DATABASE STATE` permette a OneUptime di leggere dimensioni, ultimi aggiornamenti e ultime letture.
@tab Amazon Redshift
```sql
CREATE USER oneuptime_reader PASSWORD '...';
GRANT USAGE ON SCHEMA public TO oneuptime_reader;
ALTER USER oneuptime_reader SYSLOG ACCESS UNRESTRICTED;
```

Collegati con una stringa di connessione PostgreSQL all'endpoint del cluster o del workgroup, ad esempio `postgres://oneuptime_reader:...@cluster.abc123.us-east-1.redshift.amazonaws.com:5439/dev?sslmode=require`. `SYSLOG ACCESS UNRESTRICTED` permette a OneUptime di leggere il numero di righe e le dimensioni, le ultime scritture e letture di ogni utente, e il lineage dal log delle query. Senza di esso, un cambiamento nelle righe di una tabella indica comunque quando è cambiata.
@tab Snowflake
```sql
CREATE ROLE ONEUPTIME_READER;
GRANT USAGE ON DATABASE ANALYTICS TO ROLE ONEUPTIME_READER;
GRANT USAGE ON ALL SCHEMAS IN DATABASE ANALYTICS TO ROLE ONEUPTIME_READER;
GRANT REFERENCES ON ALL TABLES IN DATABASE ANALYTICS TO ROLE ONEUPTIME_READER;
GRANT USAGE ON WAREHOUSE CHECKS_WH TO ROLE ONEUPTIME_READER;
GRANT IMPORTED PRIVILEGES ON DATABASE SNOWFLAKE TO ROLE ONEUPTIME_READER;
CREATE USER ONEUPTIME_READER DEFAULT_ROLE = ONEUPTIME_READER RSA_PUBLIC_KEY = 'MIIBIjANBgkqh...';
GRANT ROLE ONEUPTIME_READER TO USER ONEUPTIME_READER;
```

Snowflake viene letto tramite la sua API SQL con autenticazione a coppia di chiavi. Collegati con un JSON:

```json
{ "account": "myorg-myaccount", "user": "ONEUPTIME_READER", "privateKey": "-----BEGIN PRIVATE KEY-----\n...\n-----END PRIVATE KEY-----", "database": "ANALYTICS", "warehouse": "CHECKS_WH", "role": "ONEUPTIME_READER" }
```

Il catalogo viene letto con `SHOW`, che non richiede alcun warehouse, quindi la raccolta non consuma crediti. Solo i controlli girano sul warehouse, secondo la pianificazione che dai loro.
@tab Google BigQuery
Ogni dataset trovato dalla tua connessione cloud viene sorvegliato con l'account di servizio di quella connessione. Assegnagli **BigQuery Metadata Viewer** e **BigQuery Job User** sul progetto per leggere il catalogo, **BigQuery Data Viewer** sulle tabelle che leggono i tuoi controlli, e **BigQuery Resource Viewer** per il lineage dai suoi job.

Ogni raccolta legge la tabella `__TABLES__` del dataset (righe, byte e ultima modifica, senza costi) e la sua `INFORMATION_SCHEMA.COLUMNS` (fatturata al minimo di 10 MB di BigQuery). Per collegare un dataset senza connessione cloud, fornisci un JSON con una chiave dell'account di servizio:

```json
{ "projectId": "my-project", "dataset": "analytics", "location": "US", "serviceAccountJson": { "type": "service_account", "...": "..." } }
```
@tab ClickHouse
```sql
CREATE USER oneuptime_reader IDENTIFIED BY '...' SETTINGS readonly = 2;
GRANT SHOW TABLES, SHOW COLUMNS ON *.* TO oneuptime_reader;
GRANT SELECT ON system.parts TO oneuptime_reader;
GRANT SELECT ON system.part_log TO oneuptime_reader;
GRANT SELECT ON system.query_log TO oneuptime_reader;
```

ClickHouse viene letto tramite la sua interfaccia HTTP, sulla porta 8443 con TLS (ClickHouse Cloud) o 8123 senza: `clickhouse://oneuptime_reader:...@abc123.us-east-1.aws.clickhouse.cloud:8443/analytics`. Indica un database per sorvegliare solo quello, oppure omettilo per sorvegliare tutti i database tranne quelli del server stesso. `system.parts` permette a OneUptime di vedere ogni inserimento (un merge non conta), `system.part_log`, dove il server lo mantiene, fornisce l'orario di ogni inserimento, e `system.query_log` fornisce le ultime letture e il lineage una volta all'ora. Ogni istruzione viene eseguita in sola lettura, così nemmeno un utente che potrebbe scrivere riesce a farlo.
@tab Databricks
```sql
GRANT USE CATALOG, BROWSE ON CATALOG main TO `oneuptime-reader`;
GRANT USE SCHEMA ON CATALOG main TO `oneuptime-reader`;
GRANT USE CATALOG ON CATALOG system TO `oneuptime-reader`;
GRANT USE SCHEMA, SELECT ON SCHEMA system.access TO `oneuptime-reader`;
```

Un catalogo di Unity Catalog è un database. Collegati con un service principal, oppure con un token di accesso personale passato come `"token"` al posto di `clientId` e `clientSecret`:

```json
{ "host": "adb-1234567890123456.7.azuredatabricks.net", "clientId": "...", "clientSecret": "...", "catalog": "main", "warehouseId": "abc123def456" }
```

Il catalogo, le sue colonne e l'ultimo commit di ogni tabella Delta arrivano dall'API REST di Unity Catalog senza alcun SQL warehouse, quindi la raccolta non consuma risorse di calcolo. I controlli, e il lineage e le ultime letture da `system.access.table_lineage` una volta all'ora, girano sul SQL warehouse che indichi; concedi al service principal **Can use** su di esso.
@tab Oracle
```sql
CREATE USER oneuptime_reader IDENTIFIED BY "...";
GRANT CREATE SESSION TO oneuptime_reader;
GRANT READ ON sales.orders TO oneuptime_reader;
GRANT SELECT_CATALOG_ROLE TO oneuptime_reader;
```

Richiede Oracle Database 12.1 o versioni successive. Oracle viene letto con il suo protocollo, senza installare un client Oracle: `oracle://oneuptime_reader:...@orders-db.internal:1521/ORCLPDB1`. L'utente vede le tabelle che può leggere: concedi `READ` su ogni tabella da monitorare, che gli permette di interrogarle senza mai bloccarle né modificarle. `SELECT_CATALOG_ROLE` permette a OneUptime di leggere la dimensione di ogni tabella, e `ALL_TAB_MODIFICATIONS` dà inserts, updates e deletes di ogni tabella dalle ultime statistiche, e quando è cambiata l'ultima volta.
@tab Amazon Athena
Un database Glue è un database. Le sue tabelle e viste, le loro colonne e statistiche e l'ultimo commit di ogni tabella Iceberg arrivano dall'API del Glue Data Catalog, che non legge dati e non costa nulla. I controlli vengono eseguiti come query Athena nel workgroup che indichi. Connettiti con le chiavi di un utente o ruolo IAM che possa chiamare `glue:GetDatabase` e `glue:GetTables` e, per i controlli, eseguire query Athena nel workgroup con accesso in lettura ai dati delle tabelle:

```json
{ "region": "us-east-1", "accessKeyId": "AKIA...", "secretAccessKey": "...", "database": "analytics", "workgroup": "primary", "outputLocation": "s3://acme-athena-results/oneuptime/" }
```
@tab MongoDB
```javascript
use admin
db.createUser({
  user: "oneuptime_reader",
  pwd: "...",
  roles: [{ role: "readAnyDatabase", db: "admin" }]
})
```

Richiede MongoDB 4.4 o versioni successive. MongoDB viene letto con il suo driver: `mongodb+srv://oneuptime_reader:...@cluster0.example.mongodb.net/`, oppure `mongodb://` con gli host di un replica set. Un database nel percorso è l'unico monitorato; senza, viene monitorato ogni database che l'utente può leggere, e `{ role: "read", db: "orders" }` al posto di `readAnyDatabase` lo limita a uno. Documenti, dimensione e scritture di ogni collection vengono da `$collStats`, e quando ha ricevuto l'ultimo documento, dal suo `_id` più recente. I suoi campi vengono dallo schema JSON del suo validatore oppure dai nomi e tipi dei campi dei suoi 100 documenti più recenti, calcolati nel database così che nessun valore ne esca. I documenti vengono letti su un secondario quando c'è, e un controllo personalizzato è una pipeline di aggregazione, in JSON.
@tab Microsoft Dataverse
OneUptime accede all'ambiente come app. Registrane una in Microsoft Entra ID e assegnale un client secret. Poi aggiungila all'ambiente come utente applicazione: nel Power Platform admin center, apri l'ambiente, poi **Settings** > **Users + permissions** > **Application users** > **New app user**. Assegnale un ruolo di sicurezza che possa leggere le tabelle che sorvegli.

Collegati con un JSON:

```json
{ "environmentUrl": "https://contoso.crm.dynamics.com", "tenantId": "72f988bf-86f1-41af-91ab-2d7cd011db47", "clientId": "11111111-2222-3333-4444-555555555555", "clientSecret": "..." }
```

Oppure con una stringa di connessione Dataverse, nel formato che accettano i suoi SDK: `AuthType=ClientSecret;Url=https://contoso.crm.dynamics.com;ClientId=...;ClientSecret=...`. Ometti il tenant e l'ambiente indica in quale si trova.

Un ambiente contiene centinaia di tabelle proprie, quindi vengono sorvegliate solo queste: le tabelle di business principali (`account`, `contact`, `lead`, `opportunity`, `quote`, `salesorder`, `invoice`, `product`, `incident`, `email`, `phonecall`, `appointment`, `task` e `annotation`) e le tue tabelle personalizzate. Le tabelle delle app di Microsoft, i cui nomi iniziano con `msdyn_`, `adx_` o un altro prefisso `ms`, restano fuori. Indica qualsiasi altra tabella con il suo nome logico per sorvegliare anche quella: `"tables": ["msdyn_workorder", "systemuser"]`.

Ogni cinque minuti la Web API fornisce la definizione di ogni tabella, le sue righe e il suo `modifiedon` più recente, cioè quando è cambiata l'ultima volta. Le righe vengono dal conteggio che Dataverse fa una volta al giorno, quindi possono essere indietro fino a un giorno. Le colonne vengono lette una volta all'ora. Ogni raccolta fa due richieste, più una per ogni tabella sorvegliata, che vengono conteggiate nel limite dell'app di 6.000 richieste in cinque minuti. Una richiesta che fallisce per un momento su Dataverse, o per cui Dataverse chiede di attendere qualche secondo, viene inviata di nuovo, al massimo due volte; quando chiede di attendere più a lungo, le letture rimanenti aspettano la raccolta successiva. Se Dataverse non riesce a leggere una tabella, resta fuori solo quella, con il codice e il messaggio di errore di Dataverse stesso, e viene saltata fino al suo prossimo tentativo: dopo un'ora, poi dopo due, poi dopo quattro, fino a un giorno. La pagina del database elenca le tabelle saltate in **Tabelle saltate**. **Raccogli ora** le richiede tutte di nuovo subito, e lo stesso fa una modifica alle tabelle dell'ambiente o all'app che le legge. Escludi una tabella per smettere di leggerla.

I controlli vengono eseguiti come SQL di sola lettura sull'endpoint TDS dell'ambiente, sulla porta 1433 o 5558, accedendo come la stessa app. L'endpoint è attivo a meno che un amministratore non l'abbia disattivato. Dove per esso è attivo il controllo di accesso a livello di utente, il ruolo dell'app ha bisogno del privilegio **Allow user to access TDS endpoint**. Il suo SQL non ha espressioni regolari, né `WITH`, né campionamento, quindi lì un controllo legge ogni riga.
:::

## TLS verso PostgreSQL, Redshift e MySQL

La stringa di connessione dice se OneUptime usa TLS e che cosa controlla. Ovunque una stringa PostgreSQL o Redshift chieda TLS, OneUptime controlla il certificato e l'host che nomina, quindi `sslmode=require` è rigoroso quanto `sslmode=verify-full`, a differenza di `psql`.

| PostgreSQL e Redshift | MySQL e MariaDB | Che cosa fa |
| --- | --- | --- |
| `sslmode=require`, `sslmode=verify-ca` o `sslmode=verify-full` | `ssl-mode=VERIFY_IDENTITY` | Si connette con TLS, e solo a un database il cui certificato è attendibile e nomina l'host della stringa di connessione. |
| | `ssl-mode=VERIFY_CA` con `ssl-ca` | Si connette con TLS, e solo a un database il cui certificato è firmato dall'autorità in `ssl-ca`, qualunque host nomini. |
| `sslmode=no-verify` | `ssl-mode=REQUIRED` | Si connette con TLS e accetta qualsiasi certificato. Qualcuno tra OneUptime e il database potrebbe leggere la password e i dati, quindi usalo solo su una rete di cui ti fidi. |
| `sslmode=disable` | `ssl-mode=DISABLED` | Si connette senza TLS. |
| Nessuno di questi | Nessuno di questi | Usa TLS dove il database lo offre, con qualsiasi certificato, e altrove si connette senza TLS. |

Un certificato è attendibile quando lo ha firmato un'autorità di certificazione pubblica. Per uno firmato dalla tua autorità, collegati tramite una sonda e indica il file che contiene il certificato dell'autorità, con il suo percorso sulla sonda: aggiungi `sslrootcert=/path/to/ca.pem` a una stringa PostgreSQL o Redshift, oppure `ssl-ca=/path/to/ca.pem` a una MySQL. Se gestisci OneUptime in proprio, puoi invece [fidarti della tua autorità di certificazione](/docs/self-hosted/private-network-access#fidarsi-della-tua-autorità-di-certificazione) per tutte le connessioni in una volta.

## Cosa viene letto, e ogni quanto

| Cosa | Quando |
| --- | --- |
| Tabelle, viste, colonne, righe, dimensioni e ultima modifica | Ogni cinque minuti |
| Controlli | Ogni 15 minuti, ogni ora, ogni 6 ore o ogni giorno, come indica ciascuno |
| Lineage e ultime letture dalla cronologia delle query | Una volta all'ora, a partire dall'ultima lettura |

Ogni istruzione viene eseguita in sola lettura, con un timeout per istruzioni e lock dove il motore li prevede. Se Snowflake, Databricks, BigQuery, Athena, ClickHouse o Dataverse respinge una richiesta o non riesce a gestirla per un momento, con un 429, un 503 o una propria risposta che dice di essere troppo occupato, la richiesta viene inviata di nuovo, al massimo due volte ed entro un minuto di attesa per raccolta, e mai in un modo che possa eseguire un'istruzione due volte. La stringa di connessione non viene mai registrata nei log ed è rimossa da ogni errore. Una statistica che l'utente non può leggere viene omessa con un avvertimento sul database, mai con una raccolta non riuscita. Le connessioni a indirizzi privati sono rifiutate su OneUptime Cloud: usa una sonda.

## Gestire un database

Ogni database ha una pagina **Impostazioni**: scegli **Impostazioni** sulla sua riga in **Database** oppure nel suo menu.

- **Modifica dettagli** lo rinomina. Sicurezza dei dati mostra lo stesso nome.
- **Modifica connessione** gli assegna un nuovo utente, un'altra sonda o un Database Agent. Una stringa di connessione salvata non viene mai più mostrata: lascia vuoto il campo per mantenerla. Passare un database a un Database Agent elimina la sua stringa di connessione salvata, a meno che Sicurezza dei dati non la usi per campionare il contenuto del database.
- **Interrompi il monitoraggio**, nella sua **Panoramica**, smette di leggerlo per un po' e ne mantiene le tabelle e la loro cronologia. **Monitora di nuovo** riprende. Finché non viene letto di nuovo, le sue tabelle mostrano **Non monitorata** al posto della loro freschezza: nessuna è detta in ritardo, e un prodotto di dati è giudicato dalle altre sue tabelle.
- **Rimuovi dall'Osservabilità dei dati** smette di leggerlo e dimentica le sue tabelle, i loro controlli e la loro cronologia. Sicurezza dei dati conserva il database, la sua connessione e ciò che hanno trovato le sue scansioni, e il database viene proposto di nuovo in **Database che potresti collegare**.
- **Elimina database** lo elimina da OneUptime, insieme a ciò che Osservabilità dei dati e Sicurezza dei dati ne conservano. La conferma elenca prima ciò che se ne va.

Un database qui è anche un archivio dati di Sicurezza dei dati. Finché Sicurezza dei dati si basa su di esso (ha trovato il database, qualcuno ce l'ha aggiunto, oppure contiene risultati, problemi, scansioni, proprietari o un registro dei trattamenti che lo riguardano), può eliminarlo solo chi può eliminare gli archivi dati di Sicurezza dei dati, e può modificare la connessione con cui Sicurezza dei dati campiona il contenuto solo chi può modificarli. Le impostazioni lo indicano accanto al relativo pulsante. I monitor che sorvegliano un database vengono mantenuti quando questo se ne va: eliminali in **Monitor**.

## Repliche di lettura

Una replica di lettura PostgreSQL o SQL Server non muove i suoi contatori di scrittura, quindi una tabella può sembrare invariata mentre cambia. OneUptime vede che si tratta di una replica, esclude i contatori, lo indica sul database e ripiega sulla dimensione e sulle righe della tabella. Collega il primario dove puoi, oppure indica una [colonna Freshness](/docs/data-observability/table-health) per le tabelle che contano.

## Percorsi di archiviazione

Non tutto ciò su cui fai affidamento si trova in un database. Un'esportazione che arriva ogni notte in un bucket è in ritardo, o incompleta, come qualsiasi tabella. In **Percorsi di archiviazione**, scegli **Modifica percorsi** per un bucket trovato dalla tua [connessione cloud](/docs/telemetry/cloud-accounts), su Amazon S3, Google Cloud Storage o un account di archiviazione Azure, e indica i percorsi che contano, uno per riga. Su Azure, inizia ciascuno con il nome del suo container.

Ogni percorso compare allora in **Tabelle**: il suo oggetto più recente è il momento dell'ultima modifica, i suoi oggetti sono le sue righe e la loro dimensione è la sua dimensione, e valgono gli stessi avvisi. Si leggono solo nomi, dimensioni e orari, mai un oggetto. Un percorso che contiene più di 10000 oggetti non ha un conteggio, una dimensione o un oggetto più recente esatti, e lo indica: indica un percorso più stretto.

## Risoluzione dei problemi

- **Il database mostra lo stato Database Agent non pronto.** L'agente non può leggerlo adesso e la pagina del database dice perché: al suo server non è connesso alcun Database Agent, oppure l'agente è disattivato per Osservabilità dei dati (`ONEUPTIME_DATA_OBSERVABILITY=true` lo attiva), non dà notizie, è troppo vecchio (esegui di nuovo il suo `install.sh`) o si trova su un server che non è né PostgreSQL né MySQL.
- **Il database mostra lo stato Non riuscito.** Il suo messaggio dice perché: un host che OneUptime non riesce a raggiungere, un utente rifiutato, una modalità TLS che il server non accetta. Se il database è all'interno della tua rete, collegalo tramite una sonda. Per Snowflake, Databricks, BigQuery, Athena, ClickHouse e Dataverse, il messaggio indica cosa si stava leggendo, il codice e il messaggio di errore del servizio stesso e l'ID della richiesta o della query che il suo supporto può rintracciare, quando il servizio ne fornisce uno. **Raccogli ora** riprova subito e la pagina mostra com'è andata.
- **Le tabelle non mostrano alcuna ultima modifica.** L'utente non può leggere le statistiche del motore: concedi ciò che elenca la scheda del tuo motore, oppure attendi che le righe di una tabella cambino due volte.
- **Manca una tabella.** Si trova in uno schema che l'utente non può usare, oppure è esclusa sul database. Concedi `USAGE` sul suo schema, oppure rimuovi l'esclusione.
- **Una tabella MySQL non ha colonne.** L'utente ha bisogno di `REFERENCES`, come sopra: mostra le colonne di una tabella senza dare alcuna lettura delle sue righe.
- **Un ambiente Dataverse dice di aver rifiutato l'app.** Aggiungi l'app all'ambiente come utente applicazione, con un ruolo di sicurezza che possa leggere le tabelle, come nella scheda Microsoft Dataverse.
- **Una tabella Dataverse viene saltata.** Dataverse non è riuscito a leggerla e **Tabelle saltate**, nella pagina del database, dice perché, con le parole di Dataverse stesso. Se il ruolo di sicurezza dell'app non può leggere la tabella, concedigli l'accesso in lettura, poi scegli **Raccogli ora**: ogni tabella saltata viene richiesta di nuovo subito.
- **Manca una tabella Dataverse.** Vengono sorvegliate solo le tabelle di business principali e le tue tabelle personalizzate. Indicala in `tables`, con il suo nome logico.

## Passaggi successivi

:::cards
- [Salute delle tabelle](/docs/data-observability/table-health): Cosa impara ogni raccolta su ogni tabella, e gli avvisi che consiglia.
- [Controlli e riconciliazioni](/docs/data-observability/checks): Regole su ciò che contiene una tabella.
:::
