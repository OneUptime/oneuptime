# Lineage e pipeline

Il lineage dice da quali tabelle viene costruita ogni tabella, e quali pipeline la scrivono. Osservabilità dei dati lo raccoglie da sei fonti contemporaneamente - eventi OpenLineage, dbt, sincronizzazioni di Fivetran e Airbyte, job nei tuoi trace, viste e la cronologia delle query di ogni database - e lo usa per collegare ogni tabella in ritardo o danneggiata all'esecuzione che ne è la causa, così un problema apre una sola segnalazione.

## Da dove viene il lineage

| Fonte | Cosa fornisce |
| --- | --- |
| **OpenLineage** | Ogni esecuzione di un job Airflow, Dagster, Spark, dbt o Flink, con le tabelle che ha letto e scritto |
| **dbt** | Da cosa viene costruito ogni modello, ogni build come esecuzione, e il risultato di ogni test |
| **Fivetran e Airbyte** | Ogni sincronizzazione come esecuzione del suo connettore, e le tabelle grezze che carica |
| **Job nei tuoi trace** | Un CronJob Kubernetes o una funzione pianificata, le sue esecuzioni, e le tabelle che le chiamate al suo database hanno letto e scritto |
| **Viste** | Una vista viene costruita dalle tabelle su cui è definita (PostgreSQL, Redshift, MySQL 8, SQL Server, Oracle, Snowflake, BigQuery, Athena, viste e viste materializzate di ClickHouse, Databricks, MongoDB) |
| **Cronologia delle query** | Una query che ha letto una tabella e ne ha scritta un'altra (la cronologia degli accessi di Snowflake, i job di BigQuery, il log delle query di Redshift, il log delle query di ClickHouse, la tabella di lineage di Databricks) |

La scheda **Derivazione** di una tabella mostra le tabelle da cui viene costruita, le pipeline che la scrivono con la loro ultima esecuzione, e le tabelle costruite a partire da essa. Ogni arco indica dove è stato osservato.

In cima alla scheda, un diagramma disegna questa derivazione per alcuni passi in ogni direzione (tre, oppure scegli 1, 2 o 5): a sinistra ciò da cui viene costruita la tabella, a destra le tabelle e le dashboard costruite a partire da essa, e le pipeline che caricano dati dall'esterno, nel punto in cui entrano. Ogni riquadro dice com'è adesso - in ritardo, un avviso aperto, un'esecuzione non riuscita - e una freccia diventa rossa quando l'ultima esecuzione della sua pipeline non è riuscita, così una tabella in ritardo si può seguire fino all'esecuzione che l'ha fermata. Apri qualsiasi tabella per centrare il diagramma su di essa.

Un riquadro disegna al massimo dieci tabelle in ogni direzione e conta le altre, per esempio **+14**. Seleziona il numero per disegnarne fino a dieci in più dove si trovano, prima quelle con problemi, con ogni freccia tra loro e ciò che è già disegnato. **Reimposta il diagramma** torna al diagramma com'era disegnato all'inizio. Quando un lato contiene tante tabelle quante un diagramma ne può contenere, apri una tabella per centrare il diagramma su di essa.

Dove la fonte indica le colonne, la scheda **Colonne** di una tabella dice da dove viene ciascuna colonna e cosa alimenta: la cronologia degli accessi di Snowflake (edizione Enterprise, che richiede `IMPORTED PRIVILEGES` sul database `SNOWFLAKE`) e la faccetta `columnLineage` di OpenLineage.

Nella scheda **Derivazione**, scegli una colonna della tabella in **Segui una colonna** per evidenziare da dove viene e dove va: risalendo il diagramma fino alle colonne da cui è costruita, scendendo fino alle colonne costruite a partire da essa, ciascuna indicata sulla sua tabella, anche dove è stata rinominata lungo il percorso. Una freccia le cui fonti non indicano colonne può portarla oltre ciò che è evidenziato, e il diagramma lo dice.

Ogni vista della derivazione - la scheda **Derivazione** di una tabella, quella di una pipeline, quella di un avviso, la **Mappa di derivazione** e ciò che dicono OneUptime AI e l'API - mostra solo le tabelle e le pipeline che il tuo ruolo può leggere. Un ruolo limitato a ciò che possiedono i suoi membri, o ad alcune etichette, non vede mai un'altra tabella o pipeline: non viene disegnata, non è nominata su nessuna freccia e non è contata tra le tabelle più lontane.

## Mappa di derivazione

**Osservabilità dei dati > Mappa di derivazione** disegna in una sola pagina ogni flusso di dati che il tuo progetto ha visto, così vedi chi usa quali dati e dove vanno senza dover prima scegliere una tabella. Mostra:

- **Servizi** che scrivono e leggono tabelle, dagli span di database nelle tue tracce: uno span che indica la sua tabella (`db.collection.name`, o il più vecchio `db.sql.table`) e la sua istruzione (`db.operation.name`), come un `INSERT` o un `SELECT`.
- **Tabelle** costruite a partire da altre tabelle, da tutte le fonti sopra.
- **Pipeline** che caricano una tabella da dati che OneUptime non monitora, come una sincronizzazione di Fivetran. Una pipeline che sposta dati tra due tabelle monitorate è indicata sulla freccia tra loro.
- **Dashboard** e sincronizzazioni di reverse ETL nei tuoi strumenti di BI, che leggono le tabelle su cui sono costruiti, anche quando nient'altro tocca quelle tabelle. Le dashboard e le sincronizzazioni che non poggiano su nessuna tabella monitorata da OneUptime vengono disegnate con i set di dati, gli explore, i modelli e le origini dati che il loro strumento di BI riporta; quando nessuna delle dashboard di uno strumento BI poggia su una tabella monitorata, la mappa dice perché ([Lineage di Power BI](#lineage-di-power-bi)).

Ogni freccia è qualcosa che OneUptime ha registrato, mai una supposizione. I riquadri sono disposti da sinistra a destra secondo il flusso dei dati e mostrano il loro stato come nel diagramma di una tabella: rosso per una tabella in ritardo, un avviso aperto o un'esecuzione non riuscita. Una freccia è turchese dove le tracce di un servizio l'hanno vista.

Cerca una tabella, un servizio, una pipeline o una dashboard per mantenere ciò che corrisponde e tutto ciò che sta a monte e a valle. Seleziona un riquadro per evidenziare tutta la sua derivazione, vedere da dove viene e dove va, e aprirne la pagina; **Mostra solo la sua derivazione** lascia sulla mappa solo quello. Gli interruttori accanto alla ricerca escludono servizi, pipeline o dashboard. **Elenco** mostra ogni freccia come una riga, ed è ciò che apre un telefono.

Una mappa disegna fino a 400 riquadri, a partire dai flussi visti più di recente; quando il tuo progetto ne ha di più, la mappa lo dice. La stessa mappa è servita da `POST /api/data-observability/lineage/map`, per chiunque possa leggere gli asset di dati, e le loro chiavi API. Una mappa con più flussi dice quante tabelle ha lasciato fuori, ciascuna contata una volta, e può partire da altrove: scegli un database per mappare i flussi delle sue tabelle, scegli uno strumento BI per mapparne le dashboard e le origini, oppure digita un nome e scegli **Cerca in tutto il progetto** per mappare i flussi di ogni tabella, pipeline, servizio, dashboard, set di dati e origine dati il cui nome lo contiene, per quanto vecchi siano. **Mostra tutta la mappa** torna indietro. Per far partire da altrove la mappa dell'API, invia `{ "dataStoreId": "<database ID>" }`, `{ "dataBiConnectionId": "<BI tool ID>" }` o `{ "search": "orders" }`.

## OpenLineage

Invia gli eventi OpenLineage a OneUptime, senza modifiche, con una [chiave di acquisizione](/docs/telemetry/ingestion-keys) della telemetria:

- **URL:** `https://oneuptime.com/telemetry/openlineage` (su un OneUptime self-hosted, il tuo indirizzo)
- **Endpoint:** `api/v1/lineage`, il valore predefinito di OpenLineage
- **Chiave API:** la chiave di acquisizione, inviata come `Authorization: Bearer`, oppure imposta `x-oneuptime-token`

Per il provider OpenLineage di Airflow:

```bash
AIRFLOW__OPENLINEAGE__TRANSPORT='{"type": "http", "url": "https://oneuptime.com/telemetry/openlineage", "endpoint": "api/v1/lineage", "auth": {"type": "api_key", "apiKey": "YOUR_INGESTION_KEY"}}'
```

Per qualsiasi altro client OpenLineage, imposta `OPENLINEAGE_URL` e `OPENLINEAGE_API_KEY`. I dataset vengono associati alle tabelle secondo la convenzione di denominazione di OpenLineage, ad esempio `postgres://host:5432` con `database.schema.table`, `snowflake://account` con `database.schema.table`, `clickhouse://host:8443` con `database.table` e `databricks://workspace-host` con `catalog.schema.table`.

## dbt

Dopo `dbt build` (oppure run, test, seed o snapshot), invia gli artefatti del progetto con la [CLI di OneUptime](/docs/cli/index):

```bash
npm install -g @oneuptime/cli
export ONEUPTIME_URL=https://oneuptime.com
export ONEUPTIME_TELEMETRY_INGESTION_KEY=<ingestion key>
dbt build
oneuptime dbt upload
```

In CI, esegui `oneuptime dbt upload` come passaggio successivo alla build, anche quando la build fallisce, così i test non superati vengono registrati. Ogni tabella che dbt costruisce riceve un riquadro **dbt** nella sua panoramica, il lineage dei suoi modelli e i suoi test nella scheda **Controlli**; ogni build è un'esecuzione della pipeline del progetto.

## Fivetran e Airbyte

I loro webhook indicano quando ogni sincronizzazione inizia e finisce. **Pipeline > Connetti Fivetran o Airbyte** compila gli URL con una delle tue chiavi di acquisizione:

- **Fivetran:** un webhook creato con l'API REST di Fivetran, per gli eventi `sync_start` e `sync_end`, verso `https://oneuptime.com/telemetry/fivetran/v1/webhook/<ingestion key ID>`, con la chiave di acquisizione come segreto. Fivetran firma ogni consegna con essa, così la chiave non viaggia mai nell'URL.
- **Airbyte:** il webhook dell'area di lavoro impostato su `https://oneuptime.com/telemetry/airbyte/v1/webhook/<ingestion key>`, attivo per le sincronizzazioni non riuscite e per quelle riuscite. Dai ad Airbyte una chiave dedicata.

Una sincronizzazione di Fivetran riprogrammata per il limite di frequenza di un'API termina come **Riprogrammata**: non è un errore, quindi non chiama nessuno.

## Job nei tuoi trace

Molte pipeline sono un CronJob Kubernetes, o una funzione su un timer, senza uno scheduler che invii il lineage. I loro trace lo dicono comunque, senza nulla da installare. Ogni quindici minuti, gli span con l'attributo di risorsa `k8s.cronjob.name` o `k8s.job.name`, oppure `faas.name` con un `faas.trigger` pari a `timer` o `datasource`, diventano una pipeline in **Pipeline**:

- Un'esecuzione di un CronJob è il suo Job Kubernetes, e un'esecuzione di una funzione è il suo `faas.invocation_id`.
- Un'esecuzione non è riuscita quando lo è stato lo span in cima al suo trace. Una chiamata fallita e ritentata al suo interno non la fa fallire.
- Le tabelle che ha scritto e letto provengono dai suoi span di database.

Ogni esecuzione rimanda al suo trace, con i suoi log. Valgono gli stessi tre monitor, quindi un CronJob che smette di girare viene visto come in ritardo.

## Dashboard negli strumenti BI

Il vero impatto dei dati sbagliati è la dashboard che qualcuno apre. In **Dashboard BI**, aggiungi i tuoi strumenti BI con credenziali che possano leggerne le dashboard. Ogni ora l'Osservabilità dei dati legge ogni dashboard e le tabelle che la alimentano, abbina ogni tabella a una monitorata e mostra le dashboard costruite su una tabella, e sulle tabelle costruite da essa, nella sua scheda **Derivazione**, nei suoi avvisi e in Production Review.

| Strumento | Credenziali |
| --- | --- |
| **Metabase** | `{ "apiKey": "mb_..." }` |
| **Superset** | `{ "username": "...", "password": "..." }` |
| **Tableau** | `{ "tokenName": "...", "tokenSecret": "...", "site": "acme" }` |
| **Looker** | `{ "clientId": "...", "clientSecret": "..." }` |
| **Power BI** | `{ "tenantId": "...", "clientId": "...", "clientSecret": "..." }`, un service principal autorizzato a usare le API di amministrazione di sola lettura di Power BI, con le due impostazioni del tenant sui metadati di [Lineage di Power BI](#lineage-di-power-bi) attivate per le tabelle dietro ogni report. Vengono letti sia i report sia le dashboard, con le loro visualizzazioni e i loro aggiornamenti (sotto) |
| **Hightouch** | `{ "apiKey": "..." }` |
| **Census** | `{ "apiKey": "...", "region": "us" }` (oppure `eu`) |

Hightouch e Census sono strumenti di reverse ETL: una sincronizzazione che copia una tabella in un CRM dipende da quella tabella come una dashboard, quindi viene letta allo stesso modo e nominata negli avvisi della tabella.

Vengono letti solo nomi e link delle dashboard, le tabelle che interrogano e, per Power BI, chi le apre e come sono andati i loro aggiornamenti: mai i loro dati. Una credenziale salvata viene inviata solo all'indirizzo per cui è stata inserita: cambiare l'indirizzo la richiede di nuovo.

### Visualizzazioni e aggiornamenti in Power BI

Per ogni report e dashboard di Power BI, **Dashboard BI** mostra per primi quante volte è stato aperto negli ultimi 28 giorni, quando è stato aperto l'ultima volta e com'è andato l'ultimo aggiornamento dei suoi dati, con l'errore di un aggiornamento non riuscito. Quante persone l'hanno aperto, chi l'ha aperto di più e i suoi ultimi aggiornamenti sono colonne che puoi attivare. La scheda **Derivazione** di una tabella dice lo stesso di ogni dashboard costruita su di essa, con il proprietario e chi la visualizza sotto **Altro**.

- Le **visualizzazioni** vengono dal log attività di Power BI, letto tramite la sua API di amministrazione degli eventi di attività. Power BI ne conserva 28 giorni, risponde a 200 richieste all'ora e divide ogni richiesta in ore, quindi OneUptime lo legge un'ora alla volta: ogni lettura oraria aggiunge le ore trascorse dalla precedente, poi risale i 28 giorni, dalle più recenti, con al massimo 100 richieste. Un nuovo strumento Power BI mostra subito gli ultimi giorni, e tutti i 28 giorni entro un giorno; fino ad allora, le visualizzazioni dicono da quando vengono contate. Un evento può impiegare fino a un'ora per arrivare nel log, quindi le visualizzazioni sono indietro fino a due ore. Chi visualizza è indicato come lo indica Power BI, con il suo indirizzo email.
- Gli **aggiornamenti** dei set di dati su una capacità (Premium, Premium per utente o Fabric) vengono dall'elenco di amministrazione degli elementi aggiornabili di Power BI: l'ultimo aggiornamento di ogni set di dati con il suo errore, e quanti aggiornamenti sono stati eseguiti e non sono riusciti nei sette giorni che Power BI conserva.
- Gli **aggiornamenti dei set di dati su capacità condivisa** non sono in quell'elenco. Power BI mostra la cronologia degli aggiornamenti di un set di dati solo a chi può modificarlo, quindi aggiungi il service principal alla sua area di lavoro come **Collaboratore**, **Membro** o **Amministratore** e attiva per lui **Service principals can call Fabric public APIs** nelle impostazioni per sviluppatori del portale di amministrazione di Fabric. OneUptime legge allora ogni aggiornamento, con il suo errore. Fino ad allora, lo strumento BI dice di quanti set di dati non ha potuto leggere gli aggiornamenti.
- Una dashboard di Power BI i cui riquadri vengono da più set di dati mostra l'ultimo aggiornamento non riuscito o, se nessuno è fallito, il più vecchio: i suoi dati sono aggiornati solo quanto quello.

Le visualizzazioni, e gli aggiornamenti sulle capacità, non richiedono altro che l'accesso alle API di amministrazione indicato sopra: il service principal in un gruppo di sicurezza consentito da **Service principals can access read-only admin APIs**, senza autorizzazioni Power BI sull'app che richiedano il consenso di un amministratore. Quando le visualizzazioni o gli aggiornamenti non possono essere letti, le dashboard vengono comunque lette e mantenute, lo strumento BI dice cosa è stato saltato e perché, e la lettura successiva riprova.

### Avvisi sugli aggiornamenti non riusciti

Attiva **Alert on Failed Refreshes** quando aggiungi o modifichi uno strumento Power BI (uno nuovo parte con l'opzione attiva) e OneUptime mantiene per lo strumento un monitor in **Monitor**, con il suo nome. Il monitor apre un avviso per ogni set di dati il cui ultimo aggiornamento non è riuscito o è stato annullato, con il set di dati e la sua area di lavoro nel titolo dell'avviso, e lo risolve non appena un aggiornamento successivo viene completato. Un set di dati pubblicato più tardi viene sorvegliato non appena viene letto. Disattivando l'interruttore, o rimuovendo lo strumento, il monitor viene rimosso; fino ad allora è un monitor come gli altri, con i suoi proprietari, le sue policy di reperibilità e le sue finestre di manutenzione. Il monitor viene creato con le autorizzazioni di chi salva lo strumento, anche tramite l'API, dove uno strumento nuovo parte con l'interruttore disattivato. Se non è stato possibile crearlo, l'elenco degli strumenti BI dice che per ora nessuno viene informato, e **Configura avviso** lo crea.

Gli aggiornamenti non riusciti non usano i monitor delle pipeline. Un set di dati il cui aggiornamento non è riuscito continua a mostrare i dati del suo ultimo aggiornamento completato finché non se ne completa uno successivo, quindi il suo avviso resta aperto fino ad allora, mentre l'avviso di un'esecuzione non riuscita si chiude un'ora dopo l'esecuzione. E gli aggiornamenti vengono letti una volta all'ora: un aggiornamento letto fino a un'ora dopo la sua fine cadrebbe spesso fuori dall'ora che guarda **Pipeline Run Failed**, un set di dati aggiornato ogni mezz'ora diventerebbe continuamente **Pipeline Is Late**, e un aggiornamento finito ma non ancora letto sembrerebbe **Pipeline Run Unusually Long**.

- Ogni lettura oraria conserva i set di dati il cui ultimo aggiornamento terminato non è riuscito o è stato annullato. Ogni cinque minuti ciascuno scrive `oneuptime.data.bi.refresh_failed`, 1 finché fallisce e 0 per l'ora successiva al completamento di un aggiornamento successivo, e il monitor lo legge, così un errore apre un solo avviso, per quante letture orarie lo vedano.
- Un errore viene visto alla lettura oraria successiva: il suo avviso si apre fino a un'ora dopo che l'aggiornamento non è riuscito, e si risolve fino a un'ora dopo il completamento di un aggiornamento successivo.
- Un aggiornamento ancora in corso non cambia nulla: l'avviso di un set di dati il cui aggiornamento non è riuscito resta aperto mentre è in corso il suo aggiornamento successivo, e si risolve solo quando un aggiornamento viene completato.
- Su una capacità, l'elenco degli elementi aggiornabili di Power BI dà solo l'ultimo aggiornamento di ogni set di dati, quindi un aggiornamento non riuscito seguito da uno completato nella stessa ora non viene mai visto: a quel punto i dati sono di nuovo aggiornati.
- I set di dati su capacità condivisa generano avvisi solo dove i loro aggiornamenti possono essere letti (sopra), e un set di dati i cui aggiornamenti non è stato possibile leggere mantiene il suo avviso com'era finché non si possono leggere.

## Pipeline

Ogni job, progetto dbt e sincronizzazione compare in **Pipeline**, con le sue esecuzioni: quando ciascuna è iniziata e finita, quanto è durata, a quale tentativo corrispondeva dove lo scheduler lo indica (il numero di tentativo di Airflow), e l'errore di un'esecuzione non riuscita. Dopo cinque esecuzioni, ogni pipeline impara dalle proprie esecuzioni quanto dura di solito un'esecuzione e quanto tempo passa tra un'esecuzione e l'altra secondo la sua pianificazione. La pagina di una pipeline consiglia quattro monitor:

- **Pipeline Run Failed**: un'esecuzione non è riuscita o è stata interrotta.
- **Pipeline Run Unusually Long**: un'esecuzione ha impiegato il doppio del tempo abituale o più, verificato ogni cinque minuti mentre è in corso, così un'esecuzione bloccata viene notata prima che finisca.
- **Pipeline Is Late**: nessuna esecuzione è partita da più tempo di quanto la sua pianificazione consenta.
- **Pipeline Stopped by Circuit Breaker**: il circuit breaker ha risposto stop, e l'arresto dura finché non risponde go o non parte un'esecuzione.

La scheda **Proprietari** di una pipeline nomina le persone e i team che se ne occupano, e i suoi avvisi vanno a loro. La **Panoramica** e **Problemi** nominano i proprietari di una pipeline fallita o in ritardo, oppure mostrano **Nessun proprietario**, con un modo per aggiungerne uno.

Le **Regole del proprietario** possono indicare per te i proprietari di una pipeline. Nella loro scheda **Regole pipeline**, una regola confronta una pipeline con un'espressione regolare sul suo nome, come `orders_daily.load_orders`, o sul suo namespace, dove viene eseguita, come `airflow://prod`, e aggiunge le sue persone e i suoi team come proprietari della pipeline quando OneUptime vede la pipeline per la prima volta. Per aggiungerli alle pipeline che hai già, apri la regola e seleziona **Esegui ora**.

La pagina di una pipeline disegna la sua **Derivazione**, il primo posto in cui guardare quando un'esecuzione non riesce o è in ritardo: a sinistra le tabelle che legge, a destra le tabelle che scrive, la pipeline in mezzo, e ogni riquadro dice com'è adesso. Scegli più passi per vedere da cosa sono costruite quelle tabelle e cosa è costruito a partire da esse, e apri qualsiasi tabella per vedere la sua scheda **Derivazione**. Un numero di tabelle non disegnate, sul riquadro della pipeline o su quello di una tabella, ne disegna altre sul posto anche qui. Scegli una delle colonne che scrive per seguirla attraverso la pipeline: a monte fino alla colonna di ogni tabella letta da cui è stata costruita, e a valle fino a ogni tabella in cui la scrive.

## Circuit breaker

Un controllo in errore o una tabella in ritardo avvisa i suoi proprietari, ma le pipeline che leggono la tabella verrebbero eseguite comunque e copierebbero i dati sbagliati a valle. Un circuit breaker le ferma prima: il primo passaggio della pipeline chiede a OneUptime se le tabelle che legge sono in salute, e il resto viene eseguito solo quando la risposta è go.

- Un controllo in errore di una tabella che la pipeline legge la ferma sempre: un controllo con l'avviso aperto, o un test dbt fallito.
- Anche una tabella in ritardo la ferma, una volta attivato **Ferma quando una tabella che legge è in ritardo** nella pagina **Circuit breaker** della pipeline. È disattivato per ogni pipeline, perché una tabella in ritardo può significare solo una giornata tranquilla.
- Un controllo che non è stato possibile eseguire o che non è ancora stato eseguito, e una tabella senza controlli, non fermano nulla.

Il passaggio chiede con una chiave API del progetto che possa leggere Osservabilità dei dati, e indica la pipeline come `namespace/name`, con il solo nome o con il suo ID. Il circuit breaker ricava dalla sua derivazione le tabelle che la pipeline legge. Una richiesta può anche indicare `tables`, o solo quelle, ognuna come `schema.table`, con il solo nome o con il suo ID; un nome che non corrisponde a nessuna tabella torna in `notFound`, e non conta mai come una tabella che ha superato il controllo. Una tabella che la pipeline ha letto per l'ultima volta più di 30 giorni prima della sua ultima esecuzione non viene più giudicata; indicala in `tables` se la pipeline la legge ancora di tanto in tanto. Vengono giudicate solo le tabelle che la chiave API può leggere.

```bash
curl -sSf https://oneuptime.com/api/data-observability/circuit-breaker \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"pipeline": "airflow://prod/orders_daily.load_orders", "failWithStatusCode": true}'
```

Il `verdict` della risposta è `go` o `stop`. `reasons` elenca ogni controllo in errore con la sua tabella, e ogni tabella in ritardo con quanto è in ritardo; `tables` elenca ogni tabella giudicata; e `answer` dice lo stesso in poche frasi, per il log del passaggio. Con `failWithStatusCode`, un arresto risponde HTTP 412, quindi `curl -f` fa fallire il passaggio. Invia `stopsOnLateTables` come `true` o `false` per decidere per una sola richiesta, e `dryRun` come `true` per chiedere senza che la risposta venga salvata.

In Airflow, metti uno `ShortCircuitOperator` prima delle attività che leggono le tabelle: quando la sua funzione restituisce false, ogni attività successiva viene saltata.

```python title="orders_daily.py"
import os

import requests
from airflow.operators.python import ShortCircuitOperator


def inputs_are_healthy() -> bool:
    response = requests.post(
        "https://oneuptime.com/api/data-observability/circuit-breaker",
        headers={"ApiKey": os.environ["ONEUPTIME_API_KEY"]},
        json={"pipeline": "airflow://prod/orders_daily.load_orders"},
        timeout=30,
    )
    response.raise_for_status()
    answer = response.json()
    print(answer["answer"])
    return answer["verdict"] == "go"


check_inputs = ShortCircuitOperator(
    task_id="check_inputs",
    python_callable=inputs_are_healthy,
)

check_inputs >> load_orders
```

Gli hook `on-run-start` di dbt eseguono SQL nel tuo warehouse, non richieste web, quindi chiedi nel passaggio che avvia dbt: un job di CI, una riga di cron o l'attività che lo esegue. La pipeline di un progetto dbt si chiama `dbt/` seguito dal nome del progetto.

```bash
curl -sSf https://oneuptime.com/api/data-observability/circuit-breaker \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"pipeline": "dbt/analytics", "failWithStatusCode": true}' \
  && dbt build
```

Una richiesta che indica una pipeline viene salvata su di essa, a meno che sia una prova. Finché il circuit breaker ha fermato una pipeline, la sua pagina **Circuit breaker** dice da quando e perché, la sua **Panoramica** si apre sull'arresto, e **Da gestire** e **Problemi** la elencano come fermata, al posto della sua esecuzione non riuscita o in ritardo. L'arresto finisce quando il circuit breaker risponde di nuovo go, o quando un'esecuzione inizia dopo di esso. La stessa pagina ha **Testa ora**, che interroga il circuit breaker senza che la risposta venga salvata, e il passaggio per curl, Airflow e dbt con il nome della pipeline già inserito.

Per sapere di un arresto, aggiungi **Pipeline Stopped by Circuit Breaker** dalle **Raccomandazioni** della pipeline. Il suo avviso si apre quando il circuit breaker risponde stop, va ai proprietari della pipeline, resta aperto finché l'arresto è salvato e si risolve appena l'arresto finisce. Legge la metrica `oneuptime.data.pipeline.circuit_breaker_stopped` della pipeline: 1 finché il circuit breaker l'ha fermata e 0 appena non più, scritta quando il circuit breaker risponde e poi ogni cinque minuti.

Finché Osservabilità dei dati è disattivata sul server, il circuit breaker risponde go e non salva nulla: disattivare un prodotto non ferma mai una pipeline.

## Una segnalazione per causa

Quando una tabella smette di essere aggiornata, ogni tabella costruita a partire da essa smette di esserlo a sua volta. Prima che si apra un avviso sui dati, OneUptime cerca nel lineage un avviso già aperto su ciò da cui viene costruita la sua tabella o la sua pipeline: le tabelle a monte, le pipeline che le scrivono e i database in cui si trovano, fino a cinque livelli più su. Se ne trova uno, il nuovo avviso è una conseguenza di quell'avviso:

- Parte nello stato **Riconosciuto**, così nessuno viene chiamato due volte per lo stesso problema, e si risolve da solo non appena i suoi dati tornano a posto.
- Il suo feed e il suo riquadro **Dati** indicano quale avviso lo ha causato, e si unisce all'episodio della causa.

Se per la causa non è stato chiamato nessuno, il nuovo avviso chiama come qualsiasi altro. Un avviso su un intero database vale come causa solo quando dice che il database non viene più letto, come fa **Table Health Stopped Reporting**.

Il riquadro **Dati** della causa elenca il suo **Impatto a valle**: ogni avviso che ha causato. Il riquadro di un avviso su una tabella mostra anche i servizi che scrivono la tabella, con le loro scritture non riuscite, e i loro deploy e le altre modifiche nel giorno precedente l'avviso.

Sotto il riquadro **Dati**, la pagina di un avviso disegna la sua **Derivazione**: attorno alla sua tabella, come la disegna la scheda **Derivazione** della tabella, o attorno alla sua pipeline. Il percorso che sale fino all'avviso che lo ha causato e scende fino a ogni avviso che ha causato è evidenziato - la tabella o la pipeline della causa segnata come **Causa**, quelle di ogni avviso causato come **Conseguenza** - e il resto si attenua, così chi lo apre vede in quale punto della catena è iniziato il problema. Quando la causa è su una pipeline disegnata su una freccia, la freccia indica **Causa** sotto il nome della pipeline. Quando la causa riguarda un intero database, o si trova più in alto di dove arriva il diagramma, il riquadro lo dice a parole. Un avviso da un controllo su una sola colonna, come un controllo Percentuale di NULL su `customer_id`, si apre con quella colonna seguita accanto a questi percorsi, come nella scheda **Derivazione** della tabella: da dove viene e dove va, indicata su ciascuna tabella. Scegli lì un'altra colonna della tabella, oppure cancellala per vedere solo i percorsi. **Esplora la derivazione** apre la scheda **Derivazione** della tabella, o la pagina della pipeline. Un avviso causato su una pipeline disegnata su una freccia vi dice **Conseguenza** allo stesso modo, e il selettore delle colonne offre prima la colonna del controllo, poi le altre colonne della tabella nel suo ordine.

Chi non può vedere l'avviso che lo ha causato non riceve né il riquadro **Dati** né la derivazione, e un avviso causato che non può vedere non viene né evidenziato né contato.

## Lineage di Power BI

**Tabelle abbinate**, su ogni strumento BI, dice su quante tabelle monitorate sono costruite le sue dashboard e, sotto, la prima cosa che impedisce alle altre di essere abbinate. **See Why** elenca cosa ha trovato l'ultima lettura e cosa fare: i database che le tue dashboard leggono e che non sono collegati a OneUptime, ciascuno a un **Connect Database** di distanza, con il tipo e l'indirizzo già compilati; le tabelle che un database collegato non monitora, che possono essere escluse dalla sua scansione o non ancora raccolte; e le origini che non sono un database, come file e pagine web. Per Power BI indica anche un'impostazione del tenant disattivata, i flussi di dati di cui Power BI non ha voluto esportare le definizioni o che sono ancora in corso di lettura, e i set di dati che Power BI non riesce a descrivere. **Basato su**, per ogni dashboard, dice i set di dati che rappresenta e da dove vengono i loro dati, come li indica Power BI.

OneUptime legge ogni set di dati di Power BI dalla scansione dei metadati di Power BI, con la query di Power Query dietro ciascuna delle sue tabelle:

- **Il database che nomina un connettore**: SQL Server e Azure SQL (`Sql.Database`), PostgreSQL, MySQL, Oracle, Amazon Redshift, Snowflake, Google BigQuery, Databricks, Amazon Athena e Microsoft Dataverse, e lo schema e la tabella che sceglie la sua navigazione.
- **L'SQL che esegue una query**: l'opzione **SQL statement** di un connettore, `Value.NativeQuery` e `Odbc.Query`, e le tabelle dopo ogni `FROM` e `JOIN`.
- **Parametri e query condivise**: un parametro vale ovunque sia nominato, e una tabella che legge una query di staging legge ciò che legge quella query.
- **I modelli compositi** rappresentano le tabelle dei set di dati su cui sono costruiti.
- **Flussi di dati**: un set di dati costruito su un flusso di dati legge ciò che legge l'entità del flusso di dati. OneUptime esporta la definizione di ogni flusso di dati tramite l'API di amministrazione di Power BI, che non richiede altro che l'accesso alle API di amministrazione indicato sopra, e vi legge la query dell'entità come legge quella di un set di dati, entità collegate incluse. Un flusso di dati viene esportato una volta, e di nuovo quando cambia o un giorno dopo un'esportazione non riuscita: al massimo 60 per lettura, entro il limite di Power BI di 200 all'ora, quindi un tenant con molti flussi di dati viene letto per intero nel giro di qualche ora.
- **Connettori OData di Dataverse**: `Cds.Entities` e `Cds.Contents`, quelli del connettore legacy di Common Data Service, e `Dataverse.Contents` nominano una tabella con il suo set di entità (`accounts`), mentre OneUptime registra una tabella di Dataverse con il suo nome logico (`account`). Ogni raccolta di un ambiente Dataverse conserva con ogni tabella il nome del suo set di entità, che a raccoglierlo sia OneUptime o una sonda, e le tabelle di un report vengono abbinate tramite questi nomi. Una sonda più vecchia non ne invia nessuno: finché non viene aggiornata, **See Why** indica le tabelle che lascia senza abbinamento.

Un report rappresenta le tabelle del suo set di dati, e una dashboard quelle dei set di dati dei suoi riquadri. Da dove vengono i dati - il server e il nome di un database, il percorso di un file, un indirizzo web - viene dalle origini dati della scansione, che non richiedono altro che l'accesso alle API di amministrazione indicato sopra.

Power BI restituisce le tabelle di un set di dati solo dopo che un amministratore di Fabric ha attivato due impostazioni del tenant nel portale di amministrazione, in **Tenant settings > Admin API settings**, per il gruppo di sicurezza che contiene il service principal:

- **Enhance admin APIs responses with detailed metadata**: le tabelle di ogni set di dati.
- **Enhance admin APIs responses with DAX and mashup expressions**: le query che le caricano, che dicono quali tabelle di database leggono.

Power BI descrive poi un set di dati quando è stato aggiornato o ripubblicato; uno che usa solo DirectQuery, quando qualcuno ha aperto un report su di esso. Non descrive mai i set di dati in tempo reale, i set di dati con una connessione dinamica ad Analysis Services, le cartelle di lavoro Excel né i set di dati oltre 1 GB su capacità condivisa.

Ogni tabella viene abbinata a una tabella monitorata per nome, schema e database, e un server per il suo nome breve o per quello completo. Una tabella di un altro motore non viene mai abbinata, e nemmeno una in un altro database: un report su `Sales.dbo.Orders` non viene collegato ad `Archive.dbo.Orders` perché è monitorato solo `Archive`.

La prima lettura scansiona l'intero tenant. Dopo di essa, ogni lettura oraria scansiona solo le aree di lavoro cambiate dall'ultima lettura. Una volta al giorno ottiene anche l'elenco dell'intero tenant, il che rimuove i report e le aree di lavoro che non esistono più, e scansiona le aree di lavoro i cui set di dati sono arrivati senza le loro tabelle o le query che le caricano, perché queste arrivino non appena Power BI descrive i set di dati, e quelle la cui ultima scansione è la più vecchia, così che ogni area di lavoro venga scansionata almeno una volta alla settimana; **Leggi ora** scansiona solo ciò che è cambiato. OneUptime esegue fino a 16 scansioni contemporaneamente, di massimo 100 aree di lavoro ciascuna, come consente Power BI, e le scansioni di un tenant grande possono richiedere minuti: la lettura oraria le attende fino a 20 minuti e **Leggi ora** fino a 4. Un'area di lavoro la cui scansione non è riuscita o non è terminata mantiene ciò che ne è stato letto, e il messaggio dello strumento BI lo segnala. La lettura successiva la scansiona di nuovo se la sua scansione non è riuscita; una scansione non terminata non viene ricominciata, ma ripresa, e il suo risultato viene letto quando Power BI l'ha completata, entro le 24 ore in cui Power BI conserva il risultato di una scansione. In un tenant troppo grande per conservare per intero la scansione di ogni area di lavoro, OneUptime conserva per intero le scansioni delle aree di lavoro che servono alle sue dashboard, e riprende comunque le scansioni non terminate.

Gli [aggiornamenti](#visualizzazioni-e-aggiornamenti-in-power-bi) vengono letti a parte rispetto alle tabelle: un messaggio secondo cui gli aggiornamenti di alcuni set di dati non sono stati letti non dice nulla delle loro tabelle.

## Prima che una modifica venga unita

Quando una pull request modifica una tabella sorvegliata, [Production Review](/docs/ai/ai-agent) indica sulla pull request cosa ne dipende: i servizi che la leggono, le tabelle costruite a partire da essa, le dashboard su di essa e i suoi prodotti di dati. Una tabella con una copia su un database contrassegnato come Staging indica anche in cosa la copia differisce: le sue righe, le sue colonne e ciò che i controlli della tabella leggono lì, eseguiti al momento. Su un database raggiungibile solo da una sonda, i controlli vengono omessi, e lo indica.

## Passaggi successivi

:::cards
- [Prodotti di dati](/docs/data-observability/data-products): SLA di freschezza sulle tabelle che le persone usano.
- [OneUptime AI e l'API](/docs/data-observability/ai-and-api): Indagini che partono da chi scrive una tabella e dalle sue esecuzioni. In Chiedi all'IA e dagli agenti IA si può chiedere da cosa è costruita una tabella.
:::
