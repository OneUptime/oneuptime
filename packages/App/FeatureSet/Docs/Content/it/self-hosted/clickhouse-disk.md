# Disco di ClickHouse

ClickHouse conserva tutta la telemetria di un server: i suoi log, le metriche, le tracce, le eccezioni e i profili. Quando uno dei suoi dischi si riempie, ClickHouse smette di salvare la telemetria. OneUptime controlla ogni disco di ClickHouse ogni cinque minuti, e avvisa gli amministratori principali prima che uno si riempia.

:::cards
- [Cosa ti viene comunicato](#cosa-ti-viene-comunicato): Un'email, poi una notifica di interruzione.
- [Quando si riempie](#quando-si-riempie): La previsione, e gli ultimi 30 giorni di ogni disco.
- [Modificare o disattivare la notifica](#modificare-o-disattivare-la-notifica): Un interruttore nella pagina ClickHouse.
- [Dare più spazio a ClickHouse](#dare-più-spazio-a-clickhouse): Un disco più grande, o meno telemetria.
- [Pulizia automatica](#pulizia-automatica): Eliminare la telemetria più vecchia per fare spazio.
- [Impostarle dalla tua configurazione](#impostarle-dalla-tua-configurazione): Valori Helm o `config.env`, per un server nuovo.
- [Quando ClickHouse rifiuta la telemetria](#quando-clickhouse-rifiuta-la-telemetria): Tabelle in sola lettura, e Keeper.
- [Telemetria oltre la sua conservazione](#telemetria-oltre-la-sua-conservazione): Ciò che ClickHouse avrebbe dovuto eliminare, e come liberarlo.
:::

## Cosa ti viene comunicato

Conta il disco più pieno: su un cluster, è il disco più pieno di qualsiasi shard o replica. Conta anche un disco che si prevede si riempia entro 14 giorni, per quanto sia pieno: vedi [Quando si riempie](#quando-si-riempie).

| Disco usato | Cosa succede |
| --- | --- |
| 80%, la soglia di notifica | **Integrità di OneUptime > Capacità** mostra **Disco ClickHouse** vicino al suo limite, con l'impostazione che gli dà più spazio. Ogni amministratore principale riceve un'email. |
| Si prevede che si riempia entro 14 giorni | Come alla soglia. L'email dice quando il disco si riempirà. |
| Si prevede che si riempia entro 3 giorni | Ogni amministratore principale riceve la seconda email, contrassegnata come critica. |
| 90% | Ogni amministratore principale riceve la seconda email, contrassegnata come critica, e una notifica di interruzione via push e SMS, attraverso i canali scelti in **Integrità di OneUptime > Notifiche di interruzione** nell'Admin Dashboard. |
| 5 punti sotto la soglia (75%) | Di nuovo in buono stato. La prossima volta che il disco si riempie, ti viene comunicato di nuovo. |
| Sotto l'85% dopo una notifica di interruzione | Una notifica di interruzione dice che il disco ha di nuovo spazio. |

Ogni email parte una sola volta. La notifica di interruzione che dice che il disco ha di nuovo spazio parte entro 5 minuti, e ogni altra al massimo una volta all'ora.

Questo è attivo su ogni server, nuovo o aggiornato. Un server aggiornato da una versione in cui era disattivato lo attiva: vedi [Aggiornamento](/docs/installation/upgrading#altre-modifiche-nella-18).

## Quando si riempie

OneUptime prevede quando si riempirà ogni disco di ClickHouse da ciò che ClickHouse sa già: quanto spazio occupa sul disco un giorno di telemetria, negli ultimi sette giorni completi, e quanto resta un giorno di telemetria prima che la sua conservazione lo elimini. Così di un disco che si sta ancora riempiendo fino a ciò che la sua conservazione mantiene non si dice che si riempirà: la telemetria conservata per 15 giorni smette di far crescere il disco quando il suo primo giorno viene eliminato. La previsione riguarda solo la telemetria. Ciò che altro cresce sul disco, come PostgreSQL, le immagini e i backup con Docker Compose, conta in quanto è pieno il disco, e quindi nelle email all'80% e al 90%.

- **Integrità di OneUptime > Capacità** e **Integrità di OneUptime > ClickHouse** mostrano gli ultimi 30 giorni di ogni disco, e dicono quando si riempirà, come "A 40 GB al giorno, si riempirà tra circa 5 giorni", oppure dove la sua telemetria smette di crescere, come "La telemetria smette di crescere una volta raggiunta la sua conservazione. Il disco contiene allora circa 480 GB su 500 GB, se nient'altro vi cresce".
- **Integrità di OneUptime > Capacità**, in **Piano di capacità**, dice se il disco ha spazio per una volta e mezza la dimensione a cui si assestano i suoi dati, e quale dimensione basta: con il comando `helm upgrade` che la imposta su Kubernetes, oppure come dimensione a cui portare il disco del server su Docker Compose.
- Un disco che si prevede si riempia entro 14 giorni è vicino al suo limite, per quanto sia pieno: ogni amministratore principale riceve l'email, che dice quando si riempirà, e Integrità di OneUptime mostra una rilevazione **Disco ClickHouse** con il giorno. Entro 3 giorni, ricevono la seconda email, contrassegnata come critica, e la rilevazione è da correggere. La notifica di interruzione via push e SMS parte comunque al 90% di utilizzo.
- Un server nuovo dice che non c'è ancora abbastanza cronologia: la previsione richiede tre giorni di telemetria sul disco.
- Dove le parti di ClickHouse non possono essere lette, come su un nodo che non risponde, la previsione legge invece i campioni del disco stesso: la mediana delle sue variazioni da un giorno all'altro nelle ultime due settimane.
- Per una tabella che contiene telemetria che ClickHouse avrebbe dovuto eliminare si prevede che la conservi tutta, perché la sua conservazione non viene applicata: vedi [Telemetria oltre la sua conservazione](#telemetria-oltre-la-sua-conservazione).

OneUptime conserva un campione di ogni disco, e di ogni altro limite della pagina Capacità, una volta all'ora, per 400 giorni. I Worker eliminano quelli più vecchi.

Per dare più spazio a un disco che si riempie, su Kubernetes aumenta `clickhouse.persistence.size` (`clickhouseOperator.altinity.persistence.size` con l'operatore Altinity) ed esegui `helm upgrade`. Su Docker Compose, fai crescere il disco del server su cui gira. Oppure conserva meno telemetria: vedi [Dare più spazio a ClickHouse](#dare-più-spazio-a-clickhouse).

## Modificare o disattivare la notifica

:::steps
### Aprire la pagina ClickHouse
Nell'Admin Dashboard, apri **Integrità di OneUptime**, poi **ClickHouse**.

### Modificare il criterio di capacità
Seleziona **Modifica criterio di capacità**. Disattiva **Avvisa con capacità elevata**, oppure cambia **Soglia di notifica (%)**, poi salva.
:::

- Se è disattivata, non viene inviata nessuna email e nessuna notifica di interruzione sul disco di ClickHouse. **Integrità di OneUptime > Capacità** mostra comunque quanto è pieno.
- Con una soglia sopra il 90%, la seconda email e la notifica di interruzione partono invece alla soglia.

## Dare più spazio a ClickHouse

| Installazione | Cosa fare |
| --- | --- |
| Kubernetes (Helm) | Aumenta `clickhouse.persistence.size`, o `clickhouseOperator.altinity.persistence.size` con l'operatore Altinity, ed esegui `helm upgrade`. Il chart fa crescere il volume sul posto quando la sua storage class lo consente. |
| Docker Compose | Fai crescere il disco del server su cui gira Docker Compose. ClickHouse conserva i suoi dati nel volume `clickhouse`, su quel disco. |
| Qualsiasi | Conserva meno telemetria: abbassa la sua conservazione in **Impostazioni del progetto > Telemetria e APM > Conservazione dei dati**. Vedi [Conservazione dei dati](/docs/telemetry/data-retention). |

## Pulizia automatica

La pulizia automatica è disattivata finché non la attivi, nella pagina ClickHouse.

Quando è attiva, OneUptime elimina definitivamente le partizioni di telemetria più vecchie in tutto il cluster quando un disco raggiunge l'avvio della pulizia (90% se non modificato), finché ogni disco non torna all'obiettivo della pulizia (80% se non modificato). La telemetria eliminata non può essere recuperata, a meno che tu non abbia un backup.

Ogni esecuzione è in **Integrità di OneUptime > Log di integrità**, con quanto dello spazio usato sul disco più pieno era telemetria. Quando la maggior parte era altro, come con Docker Compose, dove PostgreSQL, le immagini e i backup stanno sullo stesso disco, la pulizia può non raggiungere mai il suo obiettivo: [metti i dati di OneUptime su un disco dedicato](/docs/installation/docker-compose#mettere-i-dati-di-oneuptime-su-un-disco-dedicato), oppure rimuovi le immagini delle versioni precedenti con `npm run cleanup`.

## Impostarle dalla tua configurazione

Un server installato da Helm o da Docker Compose può partire con queste impostazioni già fatte. Impostale nei valori `clickhouseCapacity` del chart Helm, oppure in `config.env` per Docker Compose:

```yaml
clickhouseCapacity:
  notifications:
    thresholdPercent: 75
  pruning:
    enabled: true
    thresholdPercent: 90
    targetPercent: 80
```

| Valore Helm | `config.env` | Cosa accetta |
| --- | --- | --- |
| `notifications.enabled` | `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED` | `true` o `false`. Attivo a meno che non sia `false` |
| `notifications.thresholdPercent` | `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT` | Una percentuale intera da 1 a 100. 80 se non impostato |
| `pruning.enabled` | `CLICKHOUSE_DATA_PRUNING_ENABLED` | `true` o `false`. Disattivato a meno che non sia `true` |
| `pruning.thresholdPercent` | `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT` | Una percentuale intera da 1 a 100. 90 se non impostato |
| `pruning.targetPercent` | `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT` | Una percentuale intera da 1 a 100, inferiore all'avvio. 80 se non impostato |

- Vengono letti una sola volta, quando il server è nuovo. Da quel momento la pagina ClickHouse contiene le impostazioni e mostra quelle in vigore.
- Un valore modificato in seguito nella configurazione non viene applicato. Modificalo nella pagina.
- Ogni valore viene controllato come lo controlla la pagina. Uno che verrebbe rifiutato, come un obiettivo sopra l'avvio, viene escluso, e il log del server dice perché. Gli altri vengono comunque impostati.
- Lascia un valore vuoto per mantenere il valore predefinito di OneUptime.

## Quando ClickHouse rifiuta la telemetria

Ogni tabella di ClickHouse in cui OneUptime conserva la telemetria è replicata, e ClickHouse Keeper la coordina, anche su un singolo server. Lì, Keeper gira dentro ClickHouse e tiene il suo log sul disco di ClickHouse, quindi un disco pieno può fermare Keeper. Una tabella che perde la sua sessione Keeper passa in sola lettura, e ClickHouse rifiuta ogni inserimento in essa pur continuando a rispondere. La panoramica di Integrità di OneUptime, e `npm run doctor`, lo dicono:

| Rilevazione | Cosa significa |
| --- | --- |
| **Inserimenti rifiutati da ClickHouse** | Negli ultimi 10 minuti ClickHouse ha rifiutato telemetria, e dice perché: `NOT_ENOUGH_SPACE` (un disco pieno), `TABLE_IS_READ_ONLY`, `KEEPER_EXCEPTION` o `NO_ZOOKEEPER` (Keeper), `AUTHENTICATION_FAILED` (non accetta più la password ClickHouse di OneUptime). Dice anche se OneUptime conserva quella telemetria, per salvarla non appena ClickHouse la accetta, o se non è stata salvata. |
| **Tabelle di ClickHouse in sola lettura** | Le tabelle che ClickHouse tiene in sola lettura, per nome. |
| **ClickHouse Keeper** | ClickHouse non riesce a raggiungere Keeper. |
| **Inserimenti distribuiti di ClickHouse** | Telemetria che ClickHouse tiene per i suoi shard e non è riuscito a inoltrare, con la tabella. |

Esegui le istruzioni qui sotto in `clickhouse-client`, e leggi nel log di ClickHouse l'errore, sulla tua installazione:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Usa il nome della tua release al posto di `my-oneuptime`. Con l'operatore Altinity, `kubectl get pods` elenca i suoi pod di ClickHouse e di Keeper.
:::

Per riportare in funzione le tabelle in sola lettura:

:::steps
### Dare spazio a ClickHouse
Se un disco è pieno, [dai prima più spazio a ClickHouse](#dare-più-spazio-a-clickhouse).

### Controllare Keeper
Su un singolo server, Keeper è ClickHouse stesso: leggi nel log di ClickHouse l'errore di Keeper. Con l'operatore Altinity, controlla i pod `<release>-clickhouse-keeper`.

### Riavviare le tabelle in sola lettura
In `clickhouse-client`, elencale, poi riavviale una per una:

```sql
SELECT database, table FROM system.replicas WHERE is_readonly;
SYSTEM RESTART REPLICA oneuptime.LogItemV3Local;
```

Se ClickHouse dice che i metadati di una tabella in Keeper sono persi, esegui invece `SYSTEM RESTORE REPLICA` su di essa.
:::

Per la telemetria tenuta per gli shard, leggi perché non è stato possibile inoltrarla:

```sql
SELECT database, table, error_count, data_files, last_exception FROM system.distribution_queue WHERE data_files > 0;
```

Correggi ciò che indica `last_exception`, come uno shard non attivo, una tabella in sola lettura o un disco pieno. ClickHouse invia poi i file da solo; `SYSTEM FLUSH DISTRIBUTED` sulla tabella li invia subito.

## Telemetria oltre la sua conservazione

ClickHouse elimina la telemetria oltre la sua conservazione nelle sue merge in background: le righe di un giorno di una stessa conservazione se ne vanno insieme, alla prima mezzanotte dopo la fine della loro conservazione. Le merge non possono girare su un disco quasi pieno, e una mutazione fallita può bloccarle. Allora la telemetria resta, e il disco si riempie più in fretta di quanto consentano le impostazioni di conservazione.

Integrità di OneUptime lo dice quando ClickHouse conserva ancora telemetria che avrebbe dovuto eliminare almeno due giorni prima, con le tabelle, le loro partizioni e la dimensione. **Integrità di OneUptime > ClickHouse** mostra quanto dei dischi di ClickHouse occupa, contando la copia di ogni replica, come **Oltre la conservazione**.

- Una partizione conta solo quando è tutta oltre la sua conservazione, su ogni nodo. Un giorno che contiene ancora telemetria entro la sua conservazione, su qualsiasi shard, non conta.
- Viene letta dalle parti di ClickHouse, su ogni nodo. Finché un nodo non risponde, **Oltre la conservazione** mostra un trattino: non si può dire.

Esegui le istruzioni qui sotto in `clickhouse-client`, sulla tua installazione:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Usa il nome della tua release al posto di `my-oneuptime`. Con l'operatore Altinity, `kubectl get pods` elenca i suoi pod di ClickHouse e di Keeper.
:::

Per liberare quello spazio:

:::steps
### Lasciare che ClickHouse esegua le merge
Se un disco è quasi pieno, [dai più spazio a ClickHouse](#dare-più-spazio-a-clickhouse). Poi, in `clickhouse-client`, cerca una mutazione fallita, e correggila o terminala:

```sql
SELECT database, table, mutation_id, latest_fail_reason FROM system.mutations WHERE latest_fail_reason != '';
```

### Applicare la conservazione
Fai applicare a ClickHouse la conservazione a ogni partizione che Integrità di OneUptime nomina, a partire dalla più vecchia. Mostra il comando per la più vecchia, con il tuo database e il tuo cluster, come:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112';
```

Elimina solo le righe oltre la loro conservazione. Seguila in `system.mutations` finché non è terminata:

```sql
SELECT database, table, mutation_id, parts_to_do, latest_fail_reason FROM system.mutations WHERE NOT is_done;
```

### Oppure eliminare la partizione
Per liberare subito lo spazio, elimina invece la partizione, su ogni nodo. `max_partition_size_to_drop = 0` toglie la protezione di ClickHouse contro l'eliminazione di una partizione oltre i 50 GB, solo per questa istruzione:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0;
```
:::

## Passaggi successivi

:::cards
- [Dimensionamento e pianificazione della capacità](/docs/installation/sizing): Quanto disco serve a ClickHouse.
- [Conservazione dei dati](/docs/telemetry/data-retention): Per quanto tempo viene conservata la telemetria.
:::
