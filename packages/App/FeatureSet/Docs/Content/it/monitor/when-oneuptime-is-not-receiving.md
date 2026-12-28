# Quando OneUptime non riceve dati

Mentre OneUptime si riavvia, viene aggiornato o smaltisce un arretrato, nulla di ciò che inviano i tuoi agenti, collector, sonde e mittenti di heartbeat può raggiungere i tuoi monitor. OneUptime registra quando accade e non conta mai quel tempo contro un server, un host o qualsiasi altra risorsa: quel tempo non è stato monitorato, quindi non è un'interruzione.

## Come funziona

Ogni processo di OneUptime che riceve dati registra ogni 30 secondi che sta ricevendo, purché raggiunga i database in cui conserva i dati. OneUptime lascia fuori tre tipi di tempo:

- Nessuna ricezione: nessun processo ha registrato nulla per più di 90 secondi. OneUptime era fermo, si stava riavviando o aggiornando, oppure non raggiungeva uno dei suoi database.
- Riconnessione: i primi 2 minuti dopo che OneUptime torna a ricevere, mentre gli agenti si riconnettono e inviano ciò che hanno conservato.
- Recupero: finché la coda dei dati in attesa di elaborazione è indietro di più di un minuto, il tempo trascorso dai dati più vecchi che vi attendono ancora. Per i monitor che leggono la telemetria, i dati in attesa di essere salvati contano allo stesso modo, su qualunque server attendano.

```mermaid title="Il tempo che OneUptime lascia fuori"
flowchart TB
    receiving["Ricezione"] -->|"nessuna registrazione per 90 secondi"| down["Nessuna ricezione"]
    down -->|"un processo registra di nuovo"| grace["Riconnessione per 2 minuti"]
    grace --> again["Ricezione"]
```

Alcuni impiegano più di questi 2 minuti a farsi sentire di nuovo, perciò OneUptime li aspetta prima di considerarli silenziosi:

- Un agente di infrastruttura di una versione precedente alla 18.8.0 può fare una pausa di 5 minuti prima di riprovare. Il suo server è dichiarato offline non prima di 6 minuti dopo che OneUptime torna a ricevere. Lo stesso vale per una sonda di una di queste versioni avviata durante l'interruzione.
- Un cron job, o qualsiasi altra cosa che invia secondo un orario, non invia nulla due volte. Ciò che ha inviato durante l'interruzione è perso, e il prossimo invio arriva quando è il suo momento. I monitor di richieste in arrivo e di email in arrivo lo aspettano ancora per quanto tempo non era arrivato nulla al ritorno di OneUptime, ma non più a lungo dei minuti dei loro criteri, e al massimo un'ora.

Ciò che era già silenzioso da troppo tempo prima dell'interruzione non viene aspettato.

Un riavvio che dura meno di 90 secondi non è un'interruzione: i collector inviano di nuovo ciò che non sono riusciti a consegnare.

## Cosa cambia in quel tempo

| Dove | Cosa fa OneUptime |
| --- | --- |
| Monitor di server / VM | Il filtro **Online** conta solo i minuti in cui OneUptime riceveva: per impostazione predefinita, un server è offline dopo 3 minuti di silenzio che OneUptime avrebbe potuto sentire. |
| Monitor di richieste in arrivo e di email in arrivo | **Ricevuto in minuti** e **Non ricevuto in minuti** contano solo i minuti in cui OneUptime riceveva. Quando un tale criterio è soddisfatto, il suo motivo dice quanti di quei minuti sono stati lasciati fuori. |
| Monitor di host, Kubernetes, Docker, metriche, log, trace e gli altri monitor che leggono la telemetria | Un controllo la cui finestra contiene tempo senza ricezione attende che quel tempo sia uscito dalla finestra, e mai più di 15 minuti dopo la sua fine. Fino ad allora non cambia nulla: nessun cambio di stato, e nessun incidente né avviso viene aperto o risolto. Finché OneUptime è indietro, un controllo legge fino ai dati più vecchi ancora in attesa invece che fino ad adesso. |
| Filtri con **Valuta questo criterio su un periodo di tempo** | Quando i risultati dei controlli precedenti attendono da più di un minuto di essere salvati, un filtro del genere non viene valutato: non apre e non risolve nulla. I filtri sull'ultimo controllo vengono valutati come sempre. |
| Host, cluster e il resto dell'inventario | Una risorsa diventa **Disconnesso** solo dopo che la sua soglia di silenzio, 15 minuti per la maggior parte, è trascorsa mentre OneUptime riceveva. |
| Sonde e agenti IA | Diventano **Disconnesso** dopo 3 minuti di silenzio mentre OneUptime riceveva. |
| Grafici di **Disponibilità** di host, host Docker e Podman e cluster Kubernetes | Quel tempo è ombreggiato come **Non monitorato**, e la linea lì si interrompe invece di scendere a inattivo. Il badge di uptime lascia fuori quel tempo; un intervallo con dati conta comunque come attivo. |
| Uptime delle pagine di stato e SLO | Entrambi si calcolano dagli stati dei monitor: senza un falso cambio di stato, nessuna falsa interruzione. |

> [!NOTE]
> Lasciare fuori del tempo non significa riempirlo. Una risorsa non viene mai mostrata come attiva per un tempo in cui OneUptime non poteva sentirla: quel tempo semplicemente non viene giudicato. Appena OneUptime torna a ricevere, una risorsa davvero inattiva viene giudicata da quel momento in base a ciò che invia, o non invia.

## Installazioni self-hosted

### All'avvio

Mentre un processo di OneUptime si avvia, risponde a ogni richiesta, tranne ai suoi controlli di stato, con `503 Service Unavailable` e `Retry-After: 5`, e un browser riceve una pagina che si ricarica da sola. I collector e gli SDK OpenTelemetry inviano di nuovo una richiesta del genere invece di scartare i dati. `/status/ready` fallisce finché il processo non è pronto, quindi Kubernetes non gli invia traffico prima.

### Repliche worker

Un processo registra che OneUptime sta ricevendo solo quando il traffico in ingresso può raggiungerlo. Se esegui repliche che si limitano a elaborare code, senza un ingress davanti, imposta su di esse `RECEIVES_INGRESS_TRAFFIC` a `false`. Altrimenti continuano a registrare mentre tutte le repliche che ricevono traffico sono ferme, e quell'interruzione torna a contare contro le tue risorse. Il chart Helm lo imposta già sui suoi pod worker, e un singolo container di OneUptime non ha bisogno di nulla.

```yaml title="Container worker"
env:
  - name: RECEIVES_INGRESS_TRAFFIC
    value: "false"
```

### Cosa viene registrato

OneUptime inizia a tenere questa registrazione quando passi a una versione che la include; il tempo precedente viene giudicato come sempre. Finché nessun processo registra che sta ricevendo, il tempo dall'ultima registrazione è trattato come un'interruzione per un'ora al massimo; dopo, il silenzio torna a contare, così una registrazione che non viene più scritta non può nascondere a lungo un'interruzione delle tue risorse. Quando OneUptime si avvia dopo un'assenza più lunga, l'ora comincia dall'avvio, così i suoi primi controlli non considerano nulla offline per il tempo in cui era assente lui stesso. Le registrazioni sono conservate per 400 giorni. Finché OneUptime non riesce a leggerle, non considera nulla silenzioso o offline, e il log del server dice perché.

I dati in attesa hanno un limite simile. La coda conta finché OneUptime ci lavora. La telemetria in attesa di essere salvata conta per un'ora, e per un'altra ora quando ClickHouse torna ad accettarla. Dopo, i monitor giudicano senza ciò che ancora attende, così una coda o un database bloccato non può zittirli a lungo, e il log del server dice quando non attendono più la telemetria.

OneUptime registra anche la telemetria che ha accettato e poi perso perché ClickHouse l'ha rifiutata finché OneUptime non ha rinunciato. Anche quel tempo viene escluso, come il resto. Le versioni precedenti alla 18.8.0 tenevano in Valkey la telemetria accettata e le attività in coda, quindi le loro registrazioni possono anche dire che la telemetria vi ha atteso troppo a lungo, che Valkey ha perso ciò che conteneva, con le code che contenevano attività in quel momento, o che non è stato possibile leggere le regole di pulizia di un progetto. Integrità di OneUptime, nell'Admin Dashboard, mostra entrambe le registrazioni dell'ultima settimana, ogni volta con quando è iniziata e finita, quanto è durata e perché. Il suo elenco di ciò che richiede attenzione, `npm run doctor` e `diagnose.sh` nominano ciascuna per un giorno dopo, e il pacchetto di supporto contiene l'ultimo mese di entrambe.

## Passi successivi

:::cards
- [Monitor host](/docs/monitor/host-monitor): Ricevere avvisi sulle metriche di un host.
- [Monitor server / VM](/docs/monitor/server-monitor): Sapere quando l'agente di un server smette di riferire.
- [Monitor richieste in arrivo](/docs/monitor/incoming-request-monitor): Trasformare un heartbeat in un dispositivo uomo morto.
- [Aggiornamento](/docs/installation/upgrading): Aggiornare un'installazione self-hosted.
:::
