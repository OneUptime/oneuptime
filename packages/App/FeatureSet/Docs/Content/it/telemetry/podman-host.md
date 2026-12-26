# Agent Podman

L'agent Podman di OneUptime è un container che esegui su un host Podman. Legge le statistiche e i file di log di ogni container dell'host e li invia a OneUptime, dove l'host compare con i suoi container, le metriche e i log. Un secondo container, l'agente IA Podman, permette a OneUptime AI di indagare sull'host. I [monitor Podman](/docs/monitor/podman-monitor) generano avvisi in base a ciò che l'agent invia.

:::cards
- [Installa l'agent](#installa-lagent): Due container, con `podman run` o Podman Compose.
- [Cosa raccoglie l'agent](#cosa-raccoglie-lagent): Le metriche e i log di ogni container.
- [I log dei container richiedono k8s-file](#i-log-dei-container-richiedono-il-driver-k8s-file): Podman scrive i log in journald a meno che tu non cambi driver.
- [Risoluzione dei problemi](#risoluzione-dei-problemi): Riavvii in loop, metriche mancanti, log mancanti.
:::

## Come funziona

L'agent è un OpenTelemetry Collector con la configurazione di OneUptime integrata. Tramite il socket dell'API compatibile con Docker di Podman legge le statistiche di ogni container ogni 30 secondi. Segue i file di log dei container e invia tutto al tuo URL di OneUptime tramite OTLP, con la chiave di acquisizione che gli fornisci.

```mermaid title="Due container sul tuo host Podman"
flowchart TB
    containers["I tuoi container"] -->|"statistiche e<br/>file di log"| agent["Agent Podman"]
    agent -->|"OTLP su HTTPS"| oneuptime["OneUptime"]
    oneuptime -->|"indaga su un incidente<br/>o un avviso"| ai["Agente IA Podman"]
    ai -->|"comandi docker<br/>in sola lettura"| containers
```

L'host si registra con i suoi primi dati, con il nome che gli dai in `PODMAN_HOST_NAME`. L'agente IA è opzionale: se lo ometti, il collector funziona allo stesso modo.

## Prima di iniziare

- Podman 4.0 o successivo, e accesso root sull'host.
- Il socket dell'API di Podman in `/run/podman/podman.sock`. Attivalo con `sudo systemctl enable --now podman.socket`.
- Una chiave di acquisizione. Creane una in **Impostazioni del progetto → Telemetria e APM → Chiavi di acquisizione** e copiane il valore.
- HTTPS in uscita dall'host verso il tuo URL di OneUptime.
- Per i log dei container, container che usano il driver di log `k8s-file`. Podman in modalità rootful scrive i log in `journald` per impostazione predefinita, che l'agent non può leggere. Vedi [I log dei container richiedono il driver k8s-file](#i-log-dei-container-richiedono-il-driver-k8s-file).

## Installa l'agent

:::steps
### Avvia l'agent

Sostituisci `YOUR_ONEUPTIME_URL` con il tuo URL di OneUptime, `YOUR_TELEMETRY_INGESTION_TOKEN` con la chiave di acquisizione e `my-podman-host` con un nome per questo host, come `prod-podman-01`. Il nome è quello con cui l'host compare in OneUptime, quindi mantienilo stabile: un nome nuovo registra un nuovo host.

:::tabs
@tab Podman CLI
```bash
podman run -d \
  --name oneuptime-podman-agent \
  --user 0:0 \
  --restart unless-stopped \
  --memory 640m \
  -v /run/podman/podman.sock:/run/podman/podman.sock:ro \
  -v /var/lib/containers/storage:/var/lib/containers/storage:ro \
  -e ONEUPTIME_URL="YOUR_ONEUPTIME_URL" \
  -e ONEUPTIME_INGESTION_KEY="YOUR_TELEMETRY_INGESTION_TOKEN" \
  -e PODMAN_HOST_NAME="my-podman-host" \
  oneuptime/podman-agent:release
```

Poi avvia accanto l'[agente IA](#agente-ia), con gli stessi valori. **Le indagini IA sono attive per impostazione predefinita**: mentre OneUptime AI indaga su un incidente o un avviso su questo host, esegue comandi `docker` in sola lettura tramite l'agente IA, sull'API compatibile con Docker di Podman, e non modifica nulla a meno che tu non consenta le correzioni. Per installare senza indagini IA, salta questo comando.

```bash
podman run -d \
  --name oneuptime-podman-ai-agent \
  --user 0:0 \
  --restart unless-stopped \
  --read-only --tmpfs /tmp \
  -v /run/podman/podman.sock:/run/podman/podman.sock:ro \
  -e ONEUPTIME_URL="YOUR_ONEUPTIME_URL" \
  -e ONEUPTIME_INGESTION_KEY="YOUR_TELEMETRY_INGESTION_TOKEN" \
  -e ONEUPTIME_AI_AGENT_RESOURCE_TYPE=podman \
  -e PODMAN_HOST_NAME="my-podman-host" \
  oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}
```
@tab Podman Compose
Salva questo file come `docker-compose.yml` in una cartella sull'host. Il secondo servizio è l'[agente IA](#agente-ia): omettilo per eseguire il collector senza indagini IA.

```yaml title="docker-compose.yml"
services:
  oneuptime-podman-agent:
    image: oneuptime/podman-agent:release
    container_name: oneuptime-podman-agent
    user: "0:0"
    mem_limit: 640m
    restart: unless-stopped
    depends_on:
      oneuptime-podman-agent-config-check:
        condition: service_completed_successfully
    volumes:
      - /run/podman/podman.sock:/run/podman/podman.sock:ro
      - /var/lib/containers/storage:/var/lib/containers/storage:ro
    environment: &collector-environment
      - ONEUPTIME_URL=YOUR_ONEUPTIME_URL
      - ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
      - PODMAN_HOST_NAME=my-podman-host
      # Log operators of your own. Their values go into .env.
      - ONEUPTIME_LOG_OPERATOR_1
      - ONEUPTIME_LOG_OPERATOR_2
      - ONEUPTIME_LOG_OPERATOR_3
      - ONEUPTIME_LOG_OPERATOR_4
      - ONEUPTIME_LOG_OPERATOR_5
    logging:
      driver: json-file
      options:
        max-size: "10m"
        max-file: "3"
  oneuptime-podman-ai-agent:
    image: oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}
    container_name: oneuptime-podman-ai-agent
    user: "0:0"
    restart: unless-stopped
    read_only: true
    tmpfs:
      - /tmp
    volumes:
      - /run/podman/podman.sock:/run/podman/podman.sock:ro
    environment:
      - ONEUPTIME_URL=YOUR_ONEUPTIME_URL
      - ONEUPTIME_INGESTION_KEY=YOUR_TELEMETRY_INGESTION_TOKEN
      - ONEUPTIME_AI_AGENT_RESOURCE_TYPE=podman
      - PODMAN_HOST_NAME=my-podman-host
  # Checks the configuration, with your log operators, before the agent starts.
  oneuptime-podman-agent-config-check:
    image: oneuptime/podman-agent:release
    container_name: oneuptime-podman-agent-config-check
    command: ["validate", "--config=/etc/otelcol-contrib/config.yaml"]
    environment: *collector-environment
    restart: "no"
```

Avvialo in quella cartella:

```bash
podman compose up -d
```
:::

### Verifica che l'agent sia in esecuzione

```bash
podman ps --filter name=oneuptime-podman-agent
podman logs -f oneuptime-podman-agent
```

I log dovrebbero mostrare questa riga una volta avviato il collector:

```text
Everything is ready. Begin running and processing data.
```

### Trova l'host in OneUptime

Apri **Prodotti → Infrastruttura → Podman → Tutti gli host**. L'host compare con il suo `PODMAN_HOST_NAME` entro un minuto circa, con i suoi container, le metriche e i log. L'agente IA risulta connesso nella pagina **Agente IA** dell'host e in fondo alla sua **Panoramica**. La pagina **Topologia** dell'host disegna i suoi progetti Compose e i suoi container su un'unica mappa: vedi [Topologia](/docs/telemetry/topology#aprire-la-mappa-di-una-risorsa).
:::

## Variabili d'ambiente

| Variabile | Obbligatoria | Descrizione |
| --- | --- | --- |
| `ONEUPTIME_URL` | Sì | Il tuo URL di OneUptime, come `https://oneuptime.com` o la tua istanza self-hosted. Usa `http://` e la sua porta se l'istanza usa solo HTTP. |
| `ONEUPTIME_INGESTION_KEY` | Sì | La chiave di acquisizione da **Impostazioni del progetto → Telemetria e APM → Chiavi di acquisizione**. |
| `PODMAN_HOST_NAME` | No | Il nome dell'host in OneUptime. Il valore predefinito è `podman-host`, quindi dai a ogni host il suo. |
| `DOCKER_API_VERSION` | No | La versione dell'API di Docker che l'agent usa con il socket di Podman. Vuota per impostazione predefinita: l'agent la negozia con il socket. Impostala solo per fissare una versione (vedi [Risoluzione dei problemi](#risoluzione-dei-problemi)). |
| da `ONEUPTIME_LOG_OPERATOR_1` a `ONEUPTIME_LOG_OPERATOR_5` | No | I tuoi operators del collector, ognuno in JSON, per un formato di log che l'agent non legge. Vedi [Leggere un formato di log proprio](#leggere-un-formato-di-log-proprio). |

Per cambiare un valore, rimuovi l'agent ed esegui di nuovo il suo comando (Podman CLI), oppure modifica `docker-compose.yml` ed esegui `podman compose up -d` (Podman Compose).

## Cosa raccoglie l'agent

| Dati | Cosa sono |
| --- | --- |
| Metriche dei container | CPU (utilizzo, percentuale, limitazione), memoria (utilizzo, limite, percentuale), I/O di rete e di blocco, uptime, riavvii e numero di processi, per container, ogni 30 secondi. |
| Log dei container | stdout e stderr di ogni container, dal file `ctr.log` che scrive il driver di log `k8s-file`. |

Le metriche e i log di ogni container vengono archiviati sotto un servizio con il nome del container. Ogni riga di log riceve una severità in base al livello che indica, come `[ERROR]`, `level=warn` o `{"level":"info"}`, e il traceback di un'eccezione conta come `ERROR`. Una riga che non ne indica nessuno è `INFO` su stdout, e non ha severità su stderr, dove i programmi scrivono la diagnostica di ogni livello. Le righe che iniziano con uno spazio o una parentesi di chiusura vengono unite alla riga precedente, quindi uno stack trace arriva come un unico record. I log dell'agent stesso vengono esclusi.

[Monitor Podman](/docs/monitor/podman-monitor#metriche-raccolte) elenca ogni metrica e il suo significato.

## Cosa mostrano le pagine dell'host

Le pagine dell'host giudicano ogni container con le stesse regole, così la panoramica, l'elenco dei container e la pagina di un container sono sempre d'accordo:

- **Panoramica**: lo stato dell'host accanto alla sua connessione, e **Richiede attenzione**: i container guasti o da controllare, i più urgenti per primi, ognuno con il motivo. Un container che la sua politica di riavvio ha riavviato più di 3 volte in 15 minuti è in un ciclo di riavvii; uno che si è riavviato, usa più dell'85% della sua memoria o è stato in esecuzione per 10 minuti o più e poi ha smesso di segnalare va controllato.
- **Contenitori**: lo stato di ogni container con le stesse parole e gli stessi colori, con il motivo, i suoi riavvii degli ultimi 15 minuti e quando è stato avviato l'ultima volta. Un container che si è fermato resta nell'elenco per 15 minuti dopo l'ultima lettura: **Ha smesso di segnalare** per uno che è stato in esecuzione per 10 minuti o più, **Non segnala** in grigio per un job o un'esecuzione una tantum terminata.
- La pagina di un container: cosa va controllato su di esso, la sua CPU, la sua memoria e i suoi riavvii, cosa è aperto su di esso, gli avvisi del container con un passaggio per attivarli e ciò che l'agente segnala su di esso.

L'agente legge solo i container in esecuzione, quindi un container già fermo all'avvio dell'agente, un codice di uscita e l'esito di un controllo di salute non compaiono.

## I log dei container richiedono il driver k8s-file

L'agent segue `/var/lib/containers/storage/overlay-containers/*/userdata/ctr.log`, i file che scrive il driver di log `k8s-file` di Podman (`json-file` è lo stesso driver in Podman). Il driver predefinito di Podman in modalità rootful è `journald`, che non lascia alcun file da leggere, e lo stesso vale per un driver remoto come `syslog`. Le metriche di un container del genere arrivano comunque; i suoi log no.

Controlla il driver di log di un container e quello predefinito di Podman:

```bash
podman inspect <container> --format '{{.HostConfig.LogConfig.Type}}'
podman info --format '{{.Host.LogDriver}}'
```

Esegui un container con `k8s-file`, oppure passa a esso un servizio Compose:

```bash
podman run --log-driver k8s-file --log-opt max-size=100m ... <image>
```

```yaml
services:
  my-app:
    image: my-app:latest
    logging:
      driver: "k8s-file"
      options:
        max-size: "100m"
```

Oppure rendilo il predefinito per ogni container creato in seguito, in `containers.conf` (`/etc/containers/containers.conf` in modalità rootful, `~/.config/containers/containers.conf` in modalità rootless):

```toml title="containers.conf"
[containers]
log_driver = "k8s-file"
log_size_max = 104857600
```

Poi ricrea i container. Un container mantiene il driver di log con cui è stato creato, quindi riavviarlo non basta.

## Leggere un formato di log proprio

L'agent legge i livelli dei formati che scrive la maggior parte dei programmi. Per un formato che non legge, come uno interno, dagli fino a cinque operators del collector tuoi, ognuno in JSON in una delle variabili da `ONEUPTIME_LOG_OPERATOR_1` a `ONEUPTIME_LOG_OPERATOR_5`. Vengono eseguiti su ogni riga di log dei container dopo che l'agent ne ha letto il container e il flusso, e prima che ne legga il livello. Per impostare il livello di una riga, scrivilo in `attributes.severity_text` come una parola che l'agent legge, ad esempio `ERROR`, `warn` o `critical`, e passa la riga a `severity-router`, il primo passaggio dell'agent. Un operator che imposta da sé la severità, come un `severity_parser`, vede il suo risultato sovrascritto: l'agent legge il livello di ogni riga dopo i tuoi operators.

Per righe come `<<E>> payment failed`, la cui lettera è il livello:

```bash
export ONEUPTIME_LOG_OPERATOR_1='{"type":"regex_parser","id":"inhouse-level","if":"body matches \"^<<[DIWEF]>> \"","regex":"^<<(?P<severity_text>[DIWEF])>> "}'
```

Il collector non si avvia con un operator che non riesce a costruire, quindi controllali prima che l'agent li esegua:

- `install.sh`, eseguito con le variabili impostate, li controlla con il `validate` del collector stesso prima di toccare l'agent che hai. Se il collector li rifiuta, lo script si ferma con il messaggio del collector e il tuo agent continua a funzionare.
- Con Podman Compose, mettili nel `.env` accanto a `docker-compose.yml`, ogni valore tra apici singoli, ed esegui `podman compose up -d`. Il servizio `oneuptime-podman-agent-config-check` esegue prima lo stesso controllo. Quando `podman compose` esegue Docker Compose, l'agent si avvia solo se lo supera; podman-compose avvia l'agent qualunque sia l'esito del controllo, quindi leggi l'output del controllo con `podman compose logs oneuptime-podman-agent-config-check`. Un `docker-compose.yml` senza quel servizio non li passa all'agent: usa quello in [Avvia l'agent](#avvia-lagent), con i tuoi valori.
- Con la Podman CLI, esegui tu il controllo, con le altre variabili dell'agent, e poi avvia l'agent con gli stessi flag `-e`:

```bash
podman run --rm \
  -e ONEUPTIME_URL="YOUR_ONEUPTIME_URL" \
  -e ONEUPTIME_INGESTION_KEY="YOUR_TELEMETRY_INGESTION_TOKEN" \
  -e PODMAN_HOST_NAME="my-podman-host" \
  -e ONEUPTIME_LOG_OPERATOR_1 \
  oneuptime/podman-agent:release validate --config=/etc/otelcol-contrib/config.yaml
```

[Agent Kubernetes](/docs/telemetry/kubernetes-agent#leggere-un-formato-di-log-proprio) spiega gli operators dell'esempio, che accetta anche l'agent Kubernetes.

## Aggiornare l'agent

Quando l'agent è più vecchio del tuo OneUptime, compare un segnale di avviso accanto a **Versione dell'agente** nella **Panoramica** dell'host. Selezionalo per vedere questi comandi.

:::tabs
@tab Podman CLI
```bash
podman pull oneuptime/podman-agent:release
podman pull oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}
podman stop oneuptime-podman-agent oneuptime-podman-ai-agent
podman rm oneuptime-podman-agent oneuptime-podman-ai-agent
```

Poi esegui di nuovo entrambi i comandi `podman run` di [Avvia l'agent](#avvia-lagent).
@tab Podman Compose
```bash
sed -i.bak 's|oneuptime/resource-ai-agent:[A-Za-z0-9._:${}-]*|oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}|g' docker-compose.yml && rm -f docker-compose.yml.bak
podman compose pull
podman compose up -d
```
:::

Il tag `release` punta sempre alla release più recente. Per fissare una versione, usa `oneuptime/podman-agent:<version>`, come `oneuptime/podman-agent:10.0.31`. La stessa immagine si trova nel GitHub Container Registry come `ghcr.io/oneuptime/podman-agent:release`.

## Disinstallare l'agent

:::tabs
@tab Podman CLI
```bash
podman rm -f oneuptime-podman-agent
podman rm -f oneuptime-podman-ai-agent
```
@tab Podman Compose
```bash
podman compose down
```
:::

L'host resta in OneUptime con i dati che ha inviato. Se non ti serve più, eliminalo con **Elimina host** nel suo menu.

## Agente IA

I comandi e il file Compose qui sopra, l'[`install.sh`](https://oneuptime.com/install/podman-agent) dell'agent Podman e il suo [`docker-compose.yml`](https://oneuptime.com/install/podman-agent/docker-compose.yml) eseguono tutti l'**Agente IA Podman**: un secondo container, `oneuptime-podman-ai-agent` (immagine `oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`), che esegue i comandi in sola lettura richiesti da OneUptime AI mentre indaga su un incidente o un avviso su questo host — tramite l'API compatibile con Docker di Podman, con la CLI `docker`: `docker ps -a`, `docker logs --tail 200 web`, `docker container inspect web` — e, solo se lo consenti, applica correzioni come il riavvio di un container specifico. Legge gli stessi `ONEUPTIME_URL`, `ONEUPTIME_INGESTION_KEY` e `PODMAN_HOST_NAME` del collector, quindi serve esattamente questo host, e compare nella pagina **Agente IA** dell'host in OneUptime.

- **Le indagini IA sono attive per impostazione predefinita.** Appena l'agent si connette, OneUptime AI lo usa per indagare sugli incidenti e sugli avvisi di questo host, e la **Panoramica** dell'host mostra lo stato dell'agent. Per fermarlo, imposta `ONEUPTIME_AI_INVESTIGATION=false` dove viene eseguito l'agent (**Cambia** sotto **Cosa può fare l'IA**, nella pagina dell'agente IA, mostra come), oppure ometti l'agent.
- È in sola lettura a meno che tu non lo avvii con `ONEUPTIME_AI_ALLOW_WRITES=true`; `ONEUPTIME_AI_WRITE_TARGETS` (per esempio `web-*,api-*`) limita i container che una correzione può toccare. Avvialo anche con `ONEUPTIME_AI_FIXES` per indicare come vengono eseguite le correzioni — `ask-for-approval` (una persona approva ciascuna), `automatic` o `bypass-approval` — e la pagina dell'agente IA lo mostra in sola lettura ([Cosa può fare l'IA, impostato dall'agent](/docs/ai/infrastructure-ai-agents#cosa-può-fare-lia-deciso-dallagente)).
- Richiede lo stesso socket del collector e viene eseguito come root con il socket montato, perché il socket appartiene a root — e per Podman in modalità rootful chi può usare il socket è root su questo host, `:ro` o no. Il limite è la policy dei comandi dell'agent: non esegue mai `exec`, `run`, `rm` o `prune`, e non modifica mai sé stesso, il collector o qualsiasi cosa in `ONEUPTIME_AI_PROTECTED_TARGETS` (glob di nomi di container).
- `install.sh --no-ai-agent` lo omette; `podman rm -f oneuptime-podman-ai-agent` lo rimuove. Aggiornalo come il collector: `podman pull oneuptime/resource-ai-agent:{{RESOURCE_AI_AGENT_IMAGE_TAG}}`, rimuovilo e avvialo di nuovo.

Cosa può eseguire, come funzionano le correzioni e come risolverne i problemi: [Agenti IA per l'infrastruttura](/docs/ai/infrastructure-ai-agents#host-docker-e-podman).

## Risoluzione dei problemi

:::details L'agent si riavvia con "client version is too new"
I log dell'agent mostrano:

```text
Error: cannot start pipelines: failed to start "docker_stats" receiver:
Error response from daemon: client version 1.44 is too new.
Maximum supported API version is 1.41
```

Un server dell'API di Docker che impone una versione massima del client ne rifiuta una più recente, quindi il receiver non parte mai e il collector termina con esso. L'agent negozia la versione con il socket (un `HEAD /_ping`, poi il massimo che riporta il socket) a meno che `DOCKER_API_VERSION` non ne indichi una, e un'immagine più vecchia dell'agent fissava `1.44`. [Aggiorna l'agent](#aggiornare-lagent) e avvialo senza `-e DOCKER_API_VERSION` (oppure togli `DOCKER_API_VERSION` da Compose).

Per fissare comunque una versione, non superare la versione dell'API che riporta il socket di Podman:

```bash
curl -s -o /dev/null -D - --unix-socket /run/podman/podman.sock http://localhost/_ping | grep -i '^api-version'
```

Poi aggiungi `-e DOCKER_API_VERSION=1.41` (o il valore che hai ottenuto) a `podman run`, oppure imposta `DOCKER_API_VERSION` in Compose. I server più recenti servono ancora le versioni più vecchie dell'API, quindi l'impostazione resta valida dopo un aggiornamento.
:::

:::details Permesso negato sul socket di Podman, oppure nessun socket
L'agent deve essere eseguito come root per leggere `/run/podman/podman.sock`. Verifica che `--user 0:0` sia nel tuo comando `podman run`, oppure `user: "0:0"` in Compose, e che il socket sia attivo: `sudo systemctl enable --now podman.socket`. Podman in modalità rootless ha invece il socket in `/run/user/<uid>/podman/podman.sock` (`systemctl --user enable --now podman.socket`) e lo storage in `~/.local/share/containers/storage`: montali al posto di `/run/podman/podman.sock` e `/var/lib/containers/storage`. L'`install.sh` dell'agent fa entrambe le cose quando lo esegui come quell'utente, e si ferma indicando il comando da eseguire quando il socket non è attivo.
:::

:::details L'host risulta disconnesso
1. Verifica che l'agent sia in esecuzione: `podman ps --filter name=oneuptime-podman-agent`
2. Cerca errori nei suoi log: `podman logs oneuptime-podman-agent 2>&1 | grep -i error`
3. Controlla `ONEUPTIME_URL` e `ONEUPTIME_INGESTION_KEY`: la chiave deve essere una chiave di acquisizione valida che non è stata disattivata.
4. Verifica che l'host raggiunga il tuo URL di OneUptime in rete.
:::

:::details Non compare nessuna metrica
1. Verifica che il socket di Podman sia montato nell'agent. La sua immagine non ha una shell, quindi guarda da un container usa e getta che ne condivide i mount: `podman run --rm --volumes-from oneuptime-podman-agent alpine:3.19 ls -la /run/podman/podman.sock`
2. Cerca errori di esportazione nei suoi log: `podman logs oneuptime-podman-agent 2>&1 | tail -100`
3. Verifica che la chiave di acquisizione sia valida e non sia scaduta.
:::

:::details La CPU dei container è una linea piatta
Un agent più vecchio invia il valore di CPU calcolato dal receiver `docker_stats` stesso, che ha bisogno della lettura delle statistiche precedente a quella attuale, e l'API compatibile con Docker di Podman non la invia mai: il receiver divide tutta la CPU usata da un container dal suo avvio per tutta la CPU usata dall'host dal suo boot. La linea si muove appena e non segue il carico, mentre `container.cpu.usage.total` sì. [Aggiorna l'agent](#aggiornare-lagent): dalla sua seconda lettura in poi invia la CPU usata da ogni container in ogni intervallo di 30 secondi. Le letture già salvate restano com'erano.
:::

:::details Container Restart Loop non scatta mai o perde dei riavvii
Un agent più vecchio non invia `container.restarts.increase`, i riavvii dal suo campione precedente di ogni container, che il modello somma. [Aggiorna l'agent](#aggiornare-lagent): dal suo secondo campione di ogni container in poi, ogni riavvio conta. Un monitor creato dal modello prima dell'aggiornamento legge invece di quanto è cresciuto `container.restarts` entro ogni minuto, e perde circa metà dei riavvii di un loop: eliminalo e crealo di nuovo dal modello.
:::

:::details Le metriche arrivano, ma i log dei container no
Molto probabilmente i tuoi container usano `journald`, il driver di log predefinito di Podman. Controlla quali file osserva l'agent e quale driver usa un container:

```bash
podman logs oneuptime-podman-agent 2>&1 | grep -E "Started watching file|no files match"
podman inspect <container> --format '{{.HostConfig.LogConfig.Type}}'
```

Se l'agent segnala `no files match the configured criteria`, passa i container a `k8s-file` e ricreali, come mostra [I log dei container richiedono il driver k8s-file](#i-log-dei-container-richiedono-il-driver-k8s-file).
:::

:::details I log finiscono su un altro host, oppure l'host si chiama podman-host
Il nome dell'host viene da `PODMAN_HOST_NAME`. Un agent avviato senza di esso riporta `podman-host`, quindi ogni host configurato così sembra lo stesso; se cambi il nome in seguito, OneUptime registra un secondo host, che riceve i nuovi dati. Imposta `PODMAN_HOST_NAME` su un nome proprio per ogni host e ricrea l'agent. Per verificare il nome che riporta l'agent:

```bash
podman inspect oneuptime-podman-agent --format '{{range .Config.Env}}{{println .}}{{end}}' | grep PODMAN_HOST_NAME
```
:::

## Passaggi successivi

:::cards
- [Monitor Podman](/docs/monitor/podman-monitor): Ricevere avvisi su CPU, memoria e riavvii dei container.
- [Database](/docs/telemetry/databases): I container di database sull'host vengono rilevati e ottengono pagine proprie.
- [Agent Kubernetes](/docs/telemetry/kubernetes-agent): Monitorare invece un cluster Kubernetes.
- [Collector OpenTelemetry sull'host](/docs/telemetry/host-otel-collector): Monitorare la macchina stessa: CPU, dischi, processi e log.
:::
