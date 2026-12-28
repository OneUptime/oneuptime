# Agent Docker Swarm

L'agent Docker Swarm di OneUptime monitora un cluster Docker Swarm: i suoi nodi, servizi, task, stack, reti overlay, secret, config e volumi, oltre alle metriche e ai log di ogni container. Lo esegui con Docker Compose su un nodo manager dello swarm, e il cluster compare in OneUptime con tutti questi elementi. I [monitor Docker Swarm](/docs/monitor/docker-swarm-monitor) inviano avvisi su ciò che arriva.

:::cards
- [Installare l'agent](#installa-lagent): Lo script di installazione o Docker Compose, su un nodo manager.
- [Cosa raccoglie l'agent](#cosa-raccoglie-lagent): L'inventario, i conteggi del cluster, e le metriche e i log dei container.
- [Agente IA](#agente-ia): Lascia che OneUptime AI legga lo swarm mentre indaga.
- [Risoluzione dei problemi](#risoluzione-dei-problemi): Uno script di diagnostica, e i problemi più comuni.
:::

## Come funziona

L'agent è composto da tre container, tutti definiti in un unico `docker-compose.yml`:

1. **Collector**: un OpenTelemetry Collector che legge `docker_stats` per le metriche di ogni container, segue i file di log dei container e segue il file con lo snapshot dell'inventario. Applica a tutto il nome del tuo cluster (`docker.swarm.cluster.name`), e alle metriche di ogni task il suo servizio e il suo nodo, poi invia tutto a OneUptime tramite OTLP.
2. **Poller dell'inventario**: un piccolo sidecar con `curl` e `jq` che ogni 5 minuti percorre l'API del manager dello swarm (`/nodes`, `/services`, `/tasks`, `/networks`, `/secrets`, `/configs`, `/volumes`) e ricava gli stack dall'etichetta di servizio `com.docker.stack.namespace`. Scrive una riga JSON per oggetto, che il collector inoltra. Ogni minuto legge anche se ogni nodo è pronto e quante repliche ogni servizio vuole ed esegue, e le scrive come metriche (dalla versione 0.161.3 dei file dell'agente).
3. **Agente IA**: `oneuptime-docker-swarm-ai-agent`, che esegue i comandi `docker` richiesti da OneUptime AI mentre indaga su un incidente o un avviso in questo cluster. È in sola lettura a meno che tu non consenta le correzioni (vedi [Agente IA](#agente-ia)).

```mermaid title="Tre container su un nodo manager"
flowchart TB
    api["API di Docker Engine<br/>sul manager"]
    files["Statistiche e file<br/>di log dei container"]
    poller["Poller dell'inventario"] -->|"ogni 5 minuti"| api
    poller -->|"Righe JSON su<br/>un volume condiviso"| collector["Collector"]
    files --> collector
    collector -->|"OTLP"| oneuptime["OneUptime"]
    oneuptime -->|"indaga su un incidente<br/>o un avviso"| ai["Agente IA Docker Swarm"]
    ai -->|"comandi docker"| api
```

Il cluster si registra con i suoi primi dati, con il nome di cluster che configuri.

## Prima di iniziare

- Un nodo **manager** dello swarm su cui eseguire l'agent: il poller dell'inventario e l'agente IA chiamano endpoint dell'API a cui rispondono solo i manager.
- Docker Engine 20.10 o successivo con il plugin Docker Compose v2.
- Una chiave di acquisizione. Creane una in **Impostazioni del progetto → Telemetria e APM → Chiavi di acquisizione** e copiane il valore.
- HTTPS in uscita dal nodo verso il tuo URL di OneUptime.

### Dove eseguire l'agent

Eseguilo su un nodo manager. Il collector riporta i container del nodo su cui gira, quindi per le metriche dei container di tutti i nodi esegui il collector su ogni nodo, tutti con lo stesso `DOCKER_SWARM_CLUSTER_NAME`; il poller dell'inventario e l'agente IA devono girare su un solo manager. `install.sh` omette l'agente IA su un nodo che non è un manager (e rimuove quello che vi aveva installato in precedenza). Un agente IA avviato comunque su un worker non si registra mai per il cluster: attende che il suo nodo diventi un manager, quindi non può scalzare l'agente IA del manager. Distribuisci l'agent come stack swarm invece che con Compose? Tieni il poller dell'inventario e l'agente IA sui manager con il vincolo `node.role == manager`.

## Installa l'agent

:::steps
### Installa e avvia l'agent

Ogni istanza di OneUptime serve lo script di installazione e i file dell'agent della propria release: i comandi qui sotto li scaricano da `https://oneuptime.com`, quindi su un'istanza self-hosted sostituisci questo indirizzo con il tuo URL. Lo script di installazione viene prima salvato come `install.sh`, così puoi leggerlo prima di eseguirlo.

:::tabs
@tab install.sh
Scarica lo script di installazione ed eseguilo su un nodo manager:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent -o install.sh
sh install.sh
```

Lo script chiede il tuo URL di OneUptime, la chiave di acquisizione e un nome per il cluster. Si installa in `/opt/oneuptime-docker-swarm-agent`, scrive un file `.env` leggibile solo dal suo proprietario, con l'hostname del nodo come `DOCKER_SWARM_NODE_NAME`, e avvia tutti e tre i container. Aggiungi `--no-ai-agent` per omettere l'agente IA.
@tab Docker Compose
Scarica `docker-compose.yml`, `otel-collector-config.yaml` e `inventory-snapshot.sh` dal tuo OneUptime in una nuova cartella su un nodo manager:

```bash
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/docker-compose.yml
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/otel-collector-config.yaml
curl -fsSLO https://oneuptime.com/install/docker-swarm-agent/inventory-snapshot.sh
chmod +x inventory-snapshot.sh
```

Crea un file `.env` accanto a essi. Contiene la chiave di acquisizione, quindi tienilo privato con `chmod 600 .env`:

```bash title=".env"
ONEUPTIME_URL=https://oneuptime.com
ONEUPTIME_INGESTION_KEY=your-telemetry-ingestion-key
DOCKER_SWARM_CLUSTER_NAME=my-swarm
```

Aggiungi al file il nome del nodo. Il collector lo applica alle metriche dei container del nodo:

```bash
echo "DOCKER_SWARM_NODE_NAME=$(docker info --format '{{.Name}}')" >> .env
```

Avvia l'agent:

```bash
docker compose up -d
```
:::

### Verifica che l'agent sia in esecuzione

```bash
docker compose ps
docker compose logs --tail 50 oneuptime-docker-swarm-agent oneuptime-docker-swarm-inventory
```

`docker compose ps` elenca tre container: il collector (`oneuptime-docker-swarm-agent`), il poller dell'inventario (`oneuptime-docker-swarm-inventory`) e l'agente IA (`oneuptime-docker-swarm-ai-agent`).

### Trova il cluster in OneUptime

Apri **Prodotti → Infrastruttura → Docker Swarm → Tutti i cluster**. Il cluster compare entro pochi minuti, e le sue pagine **Nodi**, **Servizi**, **Attività**, **Stacks**, **Reti**, **Segreti**, **Configurazioni** e **Volumi** si riempiono dopo il primo snapshot dell'inventario, entro 5 minuti. La pagina **Topologia** del cluster disegna i suoi stack, servizi, task e nodi su un'unica mappa: vedi [Topologia](/docs/telemetry/topology#aprire-la-mappa-di-una-risorsa).
:::

## Variabili d'ambiente

Lo script di installazione scrive le prime quattro in `/opt/oneuptime-docker-swarm-agent/.env`; un'installazione con Docker Compose le legge dal `.env` accanto a `docker-compose.yml`. Aggiungi o modifica lì una qualsiasi di esse, poi esegui `docker compose up -d` in quella cartella.

| Variabile | Obbligatoria | Descrizione |
| --- | --- | --- |
| `ONEUPTIME_URL` | Sì | Il tuo URL di OneUptime, come `https://oneuptime.com` o la tua istanza self-hosted. Usa `http://` e la sua porta se l'istanza usa solo HTTP. |
| `ONEUPTIME_INGESTION_KEY` | Sì | La chiave di acquisizione da **Impostazioni del progetto → Telemetria e APM → Chiavi di acquisizione**. |
| `DOCKER_SWARM_CLUSTER_NAME` | No | Il nome del cluster in OneUptime, e la chiave con cui si uniscono i dati di ogni nodo: applicato a tutto come attributo di risorsa `docker.swarm.cluster.name`. Mantienilo stabile: cambiarlo in seguito registra un secondo cluster. Il valore predefinito è `docker-swarm`. |
| `DOCKER_SWARM_NODE_NAME` | No | Il nome del nodo, applicato alle metriche e ai log dei suoi container come attributo di risorsa `docker.swarm.node.name`, in base al quale filtra un [monitor Docker Swarm](/docs/monitor/docker-swarm-monitor#impostazioni-del-monitor). Lo script di installazione lo imposta sull'hostname del nodo, come lo mostra `docker node ls`. Se è vuoto, non viene applicato alcun nome di nodo. |
| `DOCKER_INVENTORY_INTERVAL_SECONDS` | No | Ogni quanto il poller dell'inventario scatta uno snapshot, in secondi. Il valore predefinito è `300`. |
| `DOCKER_API_VERSION` | No | La versione dell'API di Docker Engine che parlano il collector e il poller dell'inventario. Vuota per impostazione predefinita: usano quella del daemon, quindi funziona con ogni Docker Engine dalla 20.10 in poi. Impostala solo per fissare una versione (vedi [Risoluzione dei problemi](#risoluzione-dei-problemi)). L'agente IA la negozia a meno che tu non ne imposti una. |
| da `ONEUPTIME_LOG_OPERATOR_1` a `ONEUPTIME_LOG_OPERATOR_5` | No | I tuoi operators del collector, ognuno in JSON, per un formato di log che l'agent non legge. Vedi [Leggere un formato di log proprio](#leggere-un-formato-di-log-proprio). |

Le impostazioni proprie dell'agente IA sono in [Agente IA](#agente-ia).

## Cosa raccoglie l'agent

| Segnale | Origine | Dove compare |
| --- | --- | --- |
| I nodi, servizi, task, stack, reti, secret, config e volumi | Il poller dell'inventario, dall'API del manager dello swarm | Gli elenchi e le pagine di dettaglio del cluster |
| Conteggi del cluster (nodi pronti, task in esecuzione, servizi, stack, …) | Lo stesso snapshot | I chip dei conteggi della panoramica e i badge del menu laterale |
| Se ogni nodo è pronto e le repliche di ogni servizio, ogni minuto | Il poller dell'inventario, come le metriche `docker.swarm.node.ready`, `docker.swarm.service.replicas.desired` e `docker.swarm.service.replicas.running` | Gli avvisi Node Not Ready e Service Replicas Mismatch, e la pagina **Metriche** |
| CPU, memoria, numero di processi e uptime dei container | Il receiver `docker_stats` | La pagina **Metriche** |
| Log stdout e stderr dei container | Il receiver `filelog` | La pagina **Log** |

Le metriche di ogni task portano l'identità del suo container, che aggiunge il receiver `docker_stats` (`container.name`, `container.image.name`, `container.id` e `container.runtime=docker`), il suo servizio e l'ID del suo nodo, che il collector copia dalle etichette che Swarm mette sul task (`docker.swarm.service.name` e `docker.swarm.node.id`), e il nome del suo nodo da `DOCKER_SWARM_NODE_NAME` (`docker.swarm.node.name`). I [monitor Docker Swarm](/docs/monitor/docker-swarm-monitor#impostazioni-del-monitor) filtrano in base a questi attributi.

### In cosa differisce dall'agent Docker

L'[agent Docker](/docs/telemetry/docker-host) modella un singolo host e applica `host.name` a tutto. L'agent Docker Swarm applica `docker.swarm.cluster.name` e mai `host.name`, di proposito: così OneUptime archivia i dati sotto il cluster swarm, invece di registrare ogni nodo come un host a sé.

## Cosa mostrano le pagine del cluster

Le pagine del cluster leggono lo stesso inventario e lo giudicano con le regole di Docker stesso, come fanno `docker node ls` e `docker service ls`, così la panoramica, gli elenchi e la pagina di un nodo, di un servizio o di un task sono sempre d'accordo:

- **Panoramica**: la salute dello swarm, e **Richiede attenzione**: cosa è rotto o va controllato, il più urgente per primo, ciascuno con il motivo e l'errore di Docker stesso. Un nodo inattivo, un manager che gli altri non raggiungono, uno swarm sul punto di perdere la maggioranza dei suoi manager, un servizio senza nessuna replica in esecuzione o a cui mancano repliche, un aggiornamento progressivo in pausa o annullato, task che falliscono di continuo. Sotto, ogni nodo a colpo d'occhio.
- **Nodi**, **Servizi** e **Attività**: lo stato di ogni riga con le stesse parole e gli stessi colori, con il motivo.
- La pagina di un nodo, di un servizio o di un task: cosa va controllato, i suoi task, cosa è aperto al riguardo, gli avvisi che lo sorvegliano con un passo per attivarli, e cosa ne riporta Docker.

## Etichettare il cluster con le etichette di progetto

Un attributo di risorsa che inizia con `oneuptime.label.` diventa un'etichetta di progetto sul cluster: `oneuptime.label.<dimension>=<value>` è l'etichetta `<dimension>:<value>`. Aggiungi gli attributi al processor `resource` in `otel-collector-config.yaml`, accanto a `docker.swarm.cluster.name`:

```yaml
processors:
  resource:
    attributes:
      # ...existing attributes...
      - key: oneuptime.label.team
        value: platform
        action: upsert
      - key: oneuptime.label.env
        value: production
        action: upsert
```

Il collector legge la sua configurazione solo all'avvio: esegui `docker compose restart oneuptime-docker-swarm-agent`. Il cluster mostra quindi le etichette `team:platform` e `env:production`. Le etichette vengono confrontate senza distinguere maiuscole e minuscole, quindi un'etichetta `Production` esistente viene riutilizzata invece che duplicata, e l'agent non rimuove mai un'etichetta che qualcuno ha aggiunto in OneUptime.

## Leggere un formato di log proprio

L'agent legge i livelli dei formati che scrive la maggior parte dei programmi. Per un formato che non legge, come uno interno, dagli fino a cinque operators del collector tuoi, ognuno in JSON in una delle variabili da `ONEUPTIME_LOG_OPERATOR_1` a `ONEUPTIME_LOG_OPERATOR_5`. Vengono eseguiti su ogni riga di log dei container dopo che l'agent ne ha letto il container e il flusso, e prima che ne legga il livello. Per impostare il livello di una riga, scrivilo in `attributes.severity_text` come una parola che l'agent legge, ad esempio `ERROR`, `warn` o `critical`, e passa la riga a `severity-router`, il primo passaggio dell'agent. Un operator che imposta da sé la severità, come un `severity_parser`, vede il suo risultato sovrascritto: l'agent legge il livello di ogni riga dopo i tuoi operators.

Per righe come `<<E>> payment failed`, la cui lettera è il livello, esegui lo script di installazione con l'operator impostato:

```bash
export ONEUPTIME_LOG_OPERATOR_1='{"type":"regex_parser","id":"inhouse-level","if":"body matches \"^<<[DIWEF]>> \"","regex":"^<<(?P<severity_text>[DIWEF])>> "}'
sh install.sh
```

Lo script scrive ogni operator in `.env` tra apici singoli e li controlla con il `validate` del collector stesso prima di sostituire il tuo `.env`. Se il collector li rifiuta, lo script si ferma con il messaggio del collector e l'agent continua a funzionare con ciò che aveva. Un operator presente in `.env` vi rimane quando esegui di nuovo lo script senza di esso; uno che contiene un apice singolo viene rifiutato, perché `.env` non può conservarlo.

Con Docker Compose, mettili nel `.env` accanto a `docker-compose.yml`, ogni valore tra apici singoli, ed esegui `docker compose up -d`. Il servizio `oneuptime-docker-swarm-agent-config-check` esegue prima lo stesso controllo, e l'agent si avvia solo se lo supera.

[Agent Kubernetes](/docs/telemetry/kubernetes-agent#leggere-un-formato-di-log-proprio) spiega gli operators dell'esempio, che accetta anche l'agent Kubernetes.

## Eseguire come servizio systemd

Per avviare l'agent insieme al nodo e riavviarlo quando si blocca, installa la sua unità systemd. Presuppone che l'agent si trovi in `/opt/oneuptime-docker-swarm-agent`, dove lo mette lo script di installazione:

```bash
sudo curl -fsSL https://oneuptime.com/install/docker-swarm-agent/systemd/oneuptime-docker-swarm-agent.service -o /etc/systemd/system/oneuptime-docker-swarm-agent.service
sudo systemctl daemon-reload
sudo systemctl enable --now oneuptime-docker-swarm-agent
```

## Aggiornare l'agent

L'agent riporta la versione dei suoi file: la release del collector che eseguono, con l'ultimo numero che sale ogni volta che OneUptime cambia i file e non il collector. Quando è più vecchia della versione distribuita da questa release di OneUptime, accanto alla versione dell'agent compare un segnale di avviso nella pagina **Panoramica** del cluster. Selezionalo per vedere questi comandi.

Esegui di nuovo lo script di installazione sul nodo manager e rispondi alle sue domande con lo stesso URL, la stessa chiave e lo stesso nome di cluster. Scarica i file più recenti, scarica le immagini e riavvia l'agent:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent -o install.sh
sh install.sh
```

Lo script riscrive `.env` a partire dalle tue risposte. Conserva solo gli elenchi di destinazioni dell'agente IA, ciò che l'IA può fare (`ONEUPTIME_AI_INVESTIGATION`, `ONEUPTIME_AI_FIXES`) e i tuoi operators dei log (da `ONEUPTIME_LOG_OPERATOR_1` a `ONEUPTIME_LOG_OPERATOR_5`): aggiungi di nuovo qualsiasi variabile che avevi impostato tu, come `DOCKER_API_VERSION`. Avevi attivato le correzioni IA? Eseguilo come `ONEUPTIME_AI_ALLOW_WRITES=true sh install.sh` per mantenerle attive. Avevi omesso l'agente IA? Passa di nuovo `--no-ai-agent`.

Con Docker Compose, scarica di nuovo i tre file nella cartella dell'agent (poi rifai le eventuali modifiche apportate a `docker-compose.yml`), scarica le immagini e riavvia:

```bash
docker compose pull
docker compose up -d --force-recreate
```

La versione del collector è fissata nei file, quindi scaricare le immagini da solo non porta avanti l'agent.

## Disinstallare l'agent

```bash
cd /opt/oneuptime-docker-swarm-agent
docker compose down
```

## Agente IA

Il `docker-compose.yml` dello swarm (e `install.sh`) esegue anche l'**Agente IA Docker Swarm**: un terzo container, `oneuptime-docker-swarm-ai-agent` (immagine `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`), che esegue i comandi `docker` in sola lettura richiesti da OneUptime AI mentre indaga su un incidente o un avviso in questo cluster — `docker node ls`, `docker service ps web --no-trunc`, `docker service logs --tail 200 web` — e, solo se lo consenti, applica correzioni come un riavvio progressivo di un servizio indicato per nome. Legge gli stessi `ONEUPTIME_URL`, `ONEUPTIME_INGESTION_KEY` e `DOCKER_SWARM_CLUSTER_NAME` del collector, quindi serve esattamente questo cluster, e compare nella pagina **IA → Agente IA** del cluster in OneUptime.

- **Le indagini IA sono attive per impostazione predefinita.** Appena l'agent si connette, OneUptime AI lo usa per indagare sugli incidenti e sugli avvisi di questo cluster, e la **Panoramica** del cluster mostra lo stato dell'agent. Per fermarlo, imposta `ONEUPTIME_AI_INVESTIGATION=false` dove viene eseguito l'agent (**Cambia** sotto **Cosa può fare l'IA**, nella pagina dell'agente IA, mostra come), oppure ometti l'agent.
- Come il poller dell'inventario, **deve girare su un nodo manager**: i comandi su nodi, servizi e task esistono solo sui manager. Su un worker non esegue nulla e non si registra per il cluster finché il nodo non diventa un manager (il suo `/status` dice perché). Eseguine uno per cluster.
- È in **sola lettura** a meno che tu non imposti `ONEUPTIME_AI_ALLOW_WRITES=true` in `.env` ed esegua `docker compose up -d` (oppure esegua `install.sh` con essa; l'installer scrive `ONEUPTIME_AI_ALLOW_WRITES`, `ONEUPTIME_AI_INVESTIGATION`, `ONEUPTIME_AI_FIXES`, `ONEUPTIME_AI_WRITE_TARGETS` e `ONEUPTIME_AI_PROTECTED_TARGETS` dal suo ambiente in `.env`, e una nuova esecuzione conserva ciò che `.env` contiene già per le ultime quattro, a meno che tu non passi quella variabile, anche vuota); `ONEUPTIME_AI_WRITE_TARGETS` (glob di nomi di servizi e nodi, per esempio `web_*,api_*`) limita ciò che una correzione può toccare. `ONEUPTIME_AI_FIXES` nello stesso `.env` indica come vengono eseguite le correzioni — `ask-for-approval` (una persona approva ciascuna), `automatic` o `bypass-approval` — e la pagina dell'agente IA lo mostra in sola lettura ([Cosa può fare l'IA, impostato dall'agent](/docs/ai/infrastructure-ai-agents#cosa-può-fare-lia-deciso-dallagente)). Svuotare un nodo richiede sempre l'approvazione di una persona, qualunque sia la modalità.
- Gira come root con il socket Docker montato, perché il socket appartiene a root — e su un manager chi può usare il socket controlla l'intero swarm, `:ro` o no. La policy dei comandi dell'agent è il limite: non crea né rimuove mai servizi o stack, non tocca mai secret o config, e non modifica mai sé stesso, il collector, il poller dell'inventario o qualsiasi cosa in `ONEUPTIME_AI_PROTECTED_TARGETS` (glob di nomi di servizi e nodi).
- `install.sh --no-ai-agent` lo omette; in alternativa, elimina il servizio `oneuptime-docker-swarm-ai-agent` da `docker-compose.yml`.

Cosa può eseguire, come funzionano le correzioni e come risolverne i problemi: [Agenti IA per l'infrastruttura](/docs/ai/infrastructure-ai-agents#cluster-docker-swarm).

## Risoluzione dei problemi

:::details Esegui prima lo script di diagnostica
L'agent include uno script, [`troubleshoot.sh`](https://oneuptime.com/install/docker-swarm-agent/troubleshoot.sh), che controlla l'intera catena: i container, che il poller dell'inventario sia su un manager (`docker node ls`), il file dello snapshot, il nome del cluster applicato a tutto, la forma del token, le metriche proprie del collector, e se OneUptime accetta la chiave di acquisizione. Quest'ultimo controllo è il più importante. OneUptime rifiuta una chiave errata con `401` (`422` per una chiave disattivata o una chiave del browser), e il collector lo registra come una riga `Exporting failed` per batch, facile da non notare. Lo script interroga `GET <url>/otlp/v1/validate` per ottenere direttamente `200` (valida) o `401` (non valida). Eseguilo sul nodo manager:

```bash
curl -fsSL https://oneuptime.com/install/docker-swarm-agent/troubleshoot.sh -o troubleshoot.sh
bash troubleshoot.sh    # add -d <dir> if you installed outside /opt/oneuptime-docker-swarm-agent
```
:::

:::details Il cluster non compare mai
Esegui prima lo script di diagnostica. Altrimenti leggi i log del collector (`docker compose logs oneuptime-docker-swarm-agent`), verifica che `ONEUPTIME_INGESTION_KEY` e `ONEUPTIME_URL` in `.env` siano corretti e che il nodo raggiunga il tuo URL di OneUptime.
:::

:::details Non compare alcun inventario
Verifica che il poller dell'inventario giri su un manager: `docker node ls` deve riuscire lì. Poi cerca righe `failed to emit ...` nei suoi log: `docker compose logs oneuptime-docker-swarm-inventory`.
:::

:::details Il cluster passa a disconnesso
Un cluster risulta disconnesso quando OneUptime non ha ricevuto nulla da esso per 15 minuti; OneUptime controlla ogni 5 minuti, e il tempo in cui era OneUptime stesso a non ricevere dati non conta. Assicurati che il container del collector resti attivo: `docker compose ps` lo mostra.
:::

:::details Il collector termina con "client version is too new"
I log del collector mostrano:

```text
Error: cannot start pipelines: failed to start "docker_stats" receiver:
Error response from daemon: client version 1.44 is too new.
Maximum supported API version is 1.41
```

La versione API più alta del daemon è inferiore a quella richiesta dal collector (Docker Engine 20.10 si ferma a `1.41`), quindi il receiver `docker_stats` non può avviarsi e il container si riavvia in loop. Il collector negozia la versione con il daemon a meno che `DOCKER_API_VERSION` non ne indichi una, e i file dell'agent precedenti alla versione 0.161.2 fissavano `1.44`. [Aggiorna l'agent](#aggiornare-lagent) e togli da `.env` qualsiasi `DOCKER_API_VERSION` con una versione (oppure lascialo vuoto, `DOCKER_API_VERSION=`), su ogni nodo su cui gira l'agent.

Per fissare comunque una versione, non superare la versione più alta del daemon:

```bash
docker version --format '{{ .Server.APIVersion }}'
```

Imposta `DOCKER_API_VERSION` su quel valore in `.env` ed esegui `docker compose up -d` su ogni nodo su cui gira l'agent. I daemon più recenti servono ancora le versioni API più vecchie, quindi l'impostazione continua a funzionare dopo l'aggiornamento di Docker.
:::

:::details Il cluster compare con il nome sbagliato
Il nome del cluster viene da `DOCKER_SWARM_CLUSTER_NAME`. Cambialo in `.env` ed esegui `docker compose up -d`: un nuovo nome registra un nuovo cluster invece di rinominare quello vecchio.
:::

:::details La CPU dei task è una linea piatta
Un `otel-collector-config.yaml` più vecchio invia il valore di CPU calcolato dal receiver `docker_stats` stesso. Dal collector 0.150.0 il receiver lo ricava da una sola lettura delle statistiche: tutta la CPU usata da un container dal suo avvio, divisa per tutta la CPU usata dal nodo dal suo boot. La linea si muove appena e non segue il carico, mentre `container.cpu.usage.total` sì. Un agent così riporta la versione 0.161.0 o precedente, quindi compare un segnale di avviso accanto alla sua versione: scarica di nuovo i file dell'agent come mostra [Aggiornare l'agent](#aggiornare-lagent). Dalla sua seconda lettura in poi il collector invia allora la CPU usata da ogni container in ogni intervallo di 30 secondi. Le letture già salvate restano com'erano.
:::

:::details L'inventario smette di cambiare
I file dell'agente precedenti alla versione 0.161.3 iniziavano ogni snapshot con gli stessi byte, così il collector scambiava il nuovo snapshot di uno swarm tranquillo per uno già letto: gli elenchi del cluster smettevano di cambiare e si svuotavano 15 minuti dopo l'avvio dell'agente. [Aggiornate l'agente](#aggiornare-lagent) sul manager su cui gira il poller dell'inventario.
:::

## Passaggi successivi

:::cards
- [Monitor Docker Swarm](/docs/monitor/docker-swarm-monitor): Avvisi su nodi, servizi, task e container.
- [Agenti IA per l'infrastruttura](/docs/ai/infrastructure-ai-agents): Cosa può eseguire l'agente IA Docker Swarm e come funzionano le correzioni.
- [Agent Docker](/docs/telemetry/docker-host): Monitora invece un singolo host Docker.
:::
