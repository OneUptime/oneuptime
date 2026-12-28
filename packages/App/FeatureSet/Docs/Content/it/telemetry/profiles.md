# Profili

La profilazione continua mostra come la vostra applicazione spende tempo CPU e memoria, funzione per funzione. OneUptime espone un'**API di acquisizione compatibile con Pyroscope**, quindi tutto ciò che può inviare dati a un server Pyroscope (il profiler eBPF di Grafana Alloy o un SDK Pyroscope per il vostro linguaggio) può inviarli a OneUptime, e leggete il risultato come flame graph accanto a log, metriche e tracce.

:::cards
- [Inviare i profili](#inviare-i-profili): Grafana Alloy con eBPF, o un SDK Pyroscope nella vostra app.
- [Endpoint di acquisizione](#endpoint-di-acquisizione): L'URL di base e i tre modi per passare la chiave.
- [Verificare che funzioni](#verificare-che-funzioni): Controllare la chiave, la pagina e lo stato dei caricamenti.
- [Esplorare i profili](#esplorare-i-profili-in-oneuptime): Il Profiler: dove va il tempo, cosa è cambiato e la correzione con l'IA.
:::

## Come funziona

Un profiler campiona i vostri processi e carica un profilo ogni pochi secondi sull'endpoint `/pyroscope` di OneUptime, con la vostra chiave di acquisizione. OneUptime memorizza ogni profilo sotto il servizio che indica e lo disegna come flame graph in **Profili**.

```mermaid title="Come i profili arrivano a OneUptime"
flowchart TB
    subgraph profilers["Profiler"]
        direction LR
        alloy["Grafana Alloy (eBPF)"]
        sdk["SDK Pyroscope<br/>nella vostra app"]
    end
    alloy -->|"API push"| endpoint["OneUptime /pyroscope"]
    sdk -->|"API ingest o push"| endpoint
    endpoint --> profiles["Profili di prestazioni"]
    profiles -.->|"ID di traccia e di span"| traces["Tracce collegate"]
```

## Prima di iniziare

Vi serve una chiave di acquisizione della telemetria di tipo **Server**. Se non ne avete ancora una:

:::steps
### Aprire le chiavi di acquisizione

Andate in **Prodotti → Impostazioni del progetto**, aprite **Telemetria e APM** nel menu laterale e selezionate **Chiavi di acquisizione**.

![L'elenco «Chiavi di acquisizione», con «Crea chiave di acquisizione» evidenziato](screen:ingestion-keys)

### Creare una chiave

Fate clic su **Crea chiave di acquisizione**. La finestra di dialogo ha già il nome della chiave compilato e **Server** selezionato (il tipo di chiave con cui invia un'applicazione o un collector), quindi fate clic su **Crea chiave di acquisizione** per crearla, oppure rinominatela prima.

### Copiare il segreto

La nuova chiave si apre nella sua pagina. Copiatene la **Chiave segreta**: è il token di acquisizione che gli esempi qui sotto chiamano `YOUR_ONEUPTIME_INGESTION_TOKEN`.

![La pagina di una chiave di acquisizione della telemetria, con la sua chiave segreta](/docs/static/images/TelemetryIngestionKeyView.png)
:::

## Endpoint di acquisizione

| Impostazione | Valore |
| --- | --- |
| URL di base (indirizzo del server Pyroscope) | `https://oneuptime.com/pyroscope` |
| Intestazione di autenticazione | `x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_TOKEN` |

I client aggiungono il proprio percorso all'URL di base (`/ingest` per la maggior parte degli SDK Pyroscope, `/push.v1.PusherService/Push` per Grafana Alloy e per l'SDK .NET da v0.14), quindi configurate sempre solo l'URL di base, senza barra finale.

OneUptime legge il token di acquisizione da una qualsiasi di queste fonti; usate quella supportata dal vostro client:

| Metodo | Quando usarlo |
| --- | --- |
| Intestazione `x-oneuptime-token` | Client che permettono di aggiungere intestazioni personalizzate. |
| `Authorization: Bearer <token>` | SDK con un'opzione `authToken` / `auth_token`: è ciò che inviano. |
| Autenticazione HTTP basic, con il token come **password** (qualsiasi nome utente) | Client che offrono solo utente e password per l'autenticazione basic. |

> [!NOTE]
> Ospitate OneUptime in autonomia? Sostituite `https://oneuptime.com` con il vostro host, per esempio `https://YOUR-ONEUPTIME-HOST/pyroscope`.

## Formati di profilo supportati

| Formato | Inviato da | Supportato |
| --- | --- | --- |
| pprof (protobuf binario, eventualmente compresso con gzip) | SDK Pyroscope per Go, Node.js e .NET; Grafana Alloy | Sì |
| Testo folded / collapsed | SDK Pyroscope per Python, Ruby e Rust (il loro formato di caricamento predefinito) | Sì |
| JFR (Java Flight Recorder) | Agente Java di Pyroscope | Non ancora: usate Grafana Alloy per i servizi Java |

## Inviare i profili

Grafana Alloy profila ogni processo di un host senza modifiche al codice ed è il modo consigliato per iniziare. Un SDK Pyroscope, invece, gira all'interno della vostra applicazione.

:::tabs
@tab Grafana Alloy
[Grafana Alloy](https://grafana.com/docs/alloy/latest/) raccoglie con eBPF i profili CPU di ogni processo di un host Linux: nessun agente nella vostra applicazione e nessuna modifica al codice. Funziona per Go, Rust, C/C++, Java, Python, Ruby, PHP, Node.js e .NET.

Create la configurazione di Alloy:

```hcl title="alloy-config.alloy"
discovery.process "all" {
  refresh_interval = "60s"
}

discovery.relabel "alloy_profiles" {
  targets = discovery.process.all.targets

  rule {
    action       = "replace"
    source_labels = ["__meta_process_exe"]
    target_label  = "service_name"
  }
}

pyroscope.ebpf "default" {
  targets    = discovery.relabel.alloy_profiles.output
  forward_to = [pyroscope.write.oneuptime.receiver]

  collect_interval = "15s"
  sample_rate      = 97
}

pyroscope.write "oneuptime" {
  endpoint {
    url = "https://oneuptime.com/pyroscope"
    headers = {
      "x-oneuptime-token" = "YOUR_ONEUPTIME_INGESTION_TOKEN",
    }
  }
}
```

Eseguitelo con Docker. eBPF richiede un container privilegiato con lo spazio dei nomi PID dell'host:

```yaml title="docker-compose.yml"
services:
  alloy:
    image: grafana/alloy:latest
    privileged: true
    pid: host
    volumes:
      - ./alloy-config.alloy:/etc/alloy/config.alloy
      - /proc:/proc:ro
      - /sys:/sys:ro
    command:
      - run
      - /etc/alloy/config.alloy
```

Oppure eseguitelo direttamente sull'host:

```bash
alloy run alloy-config.alloy
```

La regola di rietichettatura dà al servizio di ogni profilo il nome dell'eseguibile del processo.
@tab Go
L'SDK Go carica pprof. Puntate il suo indirizzo del server all'URL di base di OneUptime e passate il vostro token di acquisizione come token di autenticazione:

```go
import "github.com/grafana/pyroscope-go"

pyroscope.Start(pyroscope.Config{
    ApplicationName: "my-service",
    ServerAddress:   "https://oneuptime.com/pyroscope",
    AuthToken:       "YOUR_ONEUPTIME_INGESTION_TOKEN",
    ProfileTypes: []pyroscope.ProfileType{
        pyroscope.ProfileCPU,
        pyroscope.ProfileAllocObjects,
        pyroscope.ProfileAllocSpace,
        pyroscope.ProfileInuseObjects,
        pyroscope.ProfileInuseSpace,
        pyroscope.ProfileGoroutines,
    },
})
```
@tab Node.js
L'SDK Node.js carica pprof:

```javascript
const Pyroscope = require("@pyroscope/nodejs");

Pyroscope.init({
  serverAddress: "https://oneuptime.com/pyroscope",
  appName: "my-service",
  authToken: "YOUR_ONEUPTIME_INGESTION_TOKEN",
});

Pyroscope.start();
```
@tab Python
L'SDK Python carica testo folded:

```python
import pyroscope

pyroscope.configure(
    application_name="my-service",
    server_address="https://oneuptime.com/pyroscope",
    auth_token="YOUR_ONEUPTIME_INGESTION_TOKEN",
)
```
@tab .NET
Il profiler .NET di Pyroscope è un profiler CLR nativo: non richiede modifiche al codice e si attiva interamente tramite variabili d'ambiente. Scaricate la versione per la vostra immagine da [pyroscope-dotnet releases](https://github.com/grafana/pyroscope-dotnet/releases) (`glibc` o `musl` per Alpine, `x86_64` o `aarch64`) e caricatela nel runtime:

```dockerfile title="Dockerfile"
FROM alpine:3.20 AS pyroscope-profiler
ARG PYROSCOPE_DOTNET_VERSION=1.5.1
ADD https://github.com/grafana/pyroscope-dotnet/releases/download/pyroscope-${PYROSCOPE_DOTNET_VERSION}/pyroscope.${PYROSCOPE_DOTNET_VERSION}-glibc-x86_64.tar.gz /tmp/pyroscope.tar.gz
RUN mkdir -p /pyroscope && tar -xzf /tmp/pyroscope.tar.gz -C /pyroscope

FROM mcr.microsoft.com/dotnet/aspnet:10.0
# ... your application ...
COPY --from=pyroscope-profiler /pyroscope /pyroscope
ENV CORECLR_ENABLE_PROFILING=1
ENV CORECLR_PROFILER={BD1A650D-AC5D-4896-B64F-D6FA25D6B26A}
ENV CORECLR_PROFILER_PATH=/pyroscope/Pyroscope.Profiler.Native.so
ENV LD_PRELOAD=/pyroscope/Pyroscope.Linux.ApiWrapper.x64.so
ENV LD_LIBRARY_PATH=/pyroscope
```

Poi puntatelo a OneUptime, per esempio nel vostro ambiente Kubernetes / Helm:

```bash
PYROSCOPE_APPLICATION_NAME=my-service
PYROSCOPE_PROFILING_ENABLED=1
PYROSCOPE_SERVER_ADDRESS=https://oneuptime.com/pyroscope
PYROSCOPE_BASIC_AUTH_USER=oneuptime
PYROSCOPE_BASIC_AUTH_PASSWORD=YOUR_ONEUPTIME_INGESTION_TOKEN
```

Il token di acquisizione va nella password dell'autenticazione basic. Il nome utente può essere qualsiasi valore non vuoto, ma il profiler non invia alcuna credenziale se non sono impostati entrambi. Per inviare invece il token come intestazione, impostate `PYROSCOPE_HTTP_HEADERS={"x-oneuptime-token":"YOUR_ONEUPTIME_INGESTION_TOKEN"}`.

Come si passa il token dipende dalla versione del profiler. Le versioni 1.5 e successive ignorano `PYROSCOPE_AUTH_TOKEN`, quindi se aggiornate da una versione precedente mantenendo quell'impostazione, ogni caricamento viene rifiutato con `401`:

| Versione di pyroscope-dotnet | Carica su | Impostazione del token |
| --- | --- | --- |
| v0.13 e precedenti | `/pyroscope/ingest` | `PYROSCOPE_AUTH_TOKEN` |
| da v0.14 a 1.4 | `/pyroscope/push.v1.PusherService/Push` | `PYROSCOPE_AUTH_TOKEN` |
| 1.5 e successive | `/pyroscope/push.v1.PusherService/Push` | `PYROSCOPE_BASIC_AUTH_USER=oneuptime` e `PYROSCOPE_BASIC_AUTH_PASSWORD=<token>` (vanno impostate entrambe), oppure `PYROSCOPE_HTTP_HEADERS={"x-oneuptime-token":"<token>"}` |

Le versioni precedenti alla 1.0 hanno il tag `v<version>-pyroscope` invece di `pyroscope-<version>` (per esempio `https://github.com/grafana/pyroscope-dotnet/releases/download/v0.13.0-pyroscope/pyroscope.0.13.0-glibc-x86_64.tar.gz`); il GUID del profiler e i nomi dei file sono gli stessi in ogni versione.

La profilazione della CPU è attiva per impostazione predefinita. Le profilazioni di tempo reale, allocazioni, eccezioni e contesa dei lock sono facoltative: impostate `PYROSCOPE_PROFILING_WALLTIME_ENABLED`, `PYROSCOPE_PROFILING_ALLOCATION_ENABLED`, `PYROSCOPE_PROFILING_EXCEPTION_ENABLED` o `PYROSCOPE_PROFILING_LOCK_ENABLED` su `true`. Le etichette statiche vanno in `PYROSCOPE_LABELS` (`key:value,key:value`).

Il profiler carica ogni 15 secondi e **non** comprime i caricamenti, quindi un servizio sotto carico può inviare diversi MB per caricamento. L'ingress di OneUptime accetta fino a 16 MB su `/pyroscope`; se davanti a OneUptime c'è un altro proxy (per esempio ingress-nginx, il cui `proxy-body-size` predefinito è 1 MB), alzate anche il suo limite di dimensione per `/pyroscope`, altrimenti i caricamenti grandi vengono rifiutati con `413` prima di raggiungere OneUptime.
@tab Java
L'agente Java di Pyroscope carica i profili in formato JFR, che OneUptime non acquisisce ancora. Profilate invece i servizi Java con Grafana Alloy (la scheda **Grafana Alloy**): cattura i profili CPU della JVM senza agente né modifiche al codice.
:::

**Ruby** e **Rust** funzionano come Go, Node.js e Python: installate l'[SDK Pyroscope per il vostro linguaggio](https://grafana.com/docs/pyroscope/latest/configure-client/) e impostate l'indirizzo del server su `https://oneuptime.com/pyroscope` con il vostro token di acquisizione come token di autenticazione (oppure, se la vostra versione dell'SDK offre solo l'autenticazione basic, come password basic).

## Tipi di profilo supportati

Un pprof può dichiarare più tipi di campione; ogni profilo caricato viene memorizzato sotto uno di essi: il tempo CPU (`cpu` in nanosecondi) se lo ha, altrimenti il tempo reale, altrimenti i byte in uso e poi quelli allocati, altrimenti il tipo che indica come predefinito, altrimenti l'ultimo tipo che dichiara. Qualsiasi tipo viene memorizzato e si può consultare; i tipi seguenti hanno raggruppamento, unità ed etichette dedicati in OneUptime:

| Tipo di profilo | Mostrato come | Unità |
| --- | --- | --- |
| `cpu` | Tempo CPU | nanosecondi |
| `samples` | Tempo CPU | conteggio |
| `wall` | Tempo reale | nanosecondi |
| `inuse_space`, `alloc_space`, `heap` | Memoria (byte) | byte |
| `inuse_objects`, `alloc_objects` | Memoria (numero di oggetti) | conteggio |
| `mutex`, `contention`, `block` | Contesa dei lock | nanosecondi |
| `goroutine` | Goroutines (Go) | conteggio |

Tutto il resto (per esempio un tipo di campione personalizzato) compare in «Altro» con il suo nome originale.

## Verificare che funzioni

:::steps
### Controllare il token

Gli endpoint di acquisizione rispondono `401` a un token mancante o non valido, ma la maggior parte dei profiler non lo mostra da nessuna parte dove lo vedreste (il profiler .NET, per esempio, registra le risposte HTTP solo a livello debug). Interrogate direttamente l'endpoint di convalida:

```bash
curl -i -H "x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_TOKEN" \
  https://oneuptime.com/otlp/v1/validate
```

Un token valido restituisce `200` con `{"valid": true, ...}`, e il suo `keyType` deve essere `Server`: anche una chiave per browser è valida, ma non può inviare profili. Un token sconosciuto, revocato, disattivato o scaduto restituisce `401`.

### Aprire la pagina dei profili

Nella dashboard di OneUptime andate in **Prodotti → Profili**. Con l'intervallo di raccolta di 15 secondi di Alloy (o l'intervallo di caricamento degli SDK, da 10 a 15 secondi), i primi profili e i loro flame graph compaiono entro un paio di minuti dall'avvio dell'agente.

### Controllare il servizio

I profili vengono associati al servizio di telemetria indicato da `application_name` / `appName` / `PYROSCOPE_APPLICATION_NAME` dell'SDK (o dal nome dell'eseguibile del processo con la regola di rietichettatura di Alloy vista sopra).

### Ancora niente? Guardate lo stato dei caricamenti

Per il profiler .NET, impostate `DD_TRACE_DEBUG=1` sull'applicazione per un minuto: registrerà una riga `PyroscopePprofSink <status>` per ogni caricamento. `200` significa che OneUptime l'ha accettato; `401` è il token; `404` di solito significa che a `PYROSCOPE_SERVER_ADDRESS` manca il suffisso `/pyroscope`; `413` significa che un proxy davanti a OneUptime ha rifiutato il caricamento per le sue dimensioni (vedete la scheda **.NET** in [Inviare i profili](#inviare-i-profili)). Se ospitate OneUptime in autonomia, il log di accesso dell'ingress (nginx) registra lo stesso stato per ogni richiesta a `/pyroscope`.
:::

## Esplorare i profili in OneUptime

**Prodotti → Profili** apre il Profiler sulla sua **Panoramica**. Risponde a parole prima di qualsiasi grafico: dove va il tempo («JSON.parse occupa 42% del totale di tempo CPU in checkout.») e, quando la funzione più impegnata è di una libreria o del runtime, la funzione del vostro codice che occupa di più, con il codice di librerie e runtime che chiama. In alto, scegliete un servizio, un tipo di profilo per cui ha dati (**Tempo CPU**, **Tempo reale**, **Memoria**, **Allocazioni**, **Lock** o **Goroutines**, oppure un tipo in **Altri tipi di profilo**) e un intervallo.

| Scheda | Cosa mostra |
| --- | --- |
| **Dove va il tempo CPU** | Tutti i profili dell'intervallo, uniti in un unico flame graph. Più un frame è largo, più grande è la sua quota. Fate clic su un frame per ingrandirlo. |
| **Funzioni** | Le funzioni che occupano di più, ordinate per **Proprio** (il tempo nel codice proprio della funzione), **Totale** (con tutto ciò che chiama) o **Il tuo codice** (le vostre funzioni, ciascuna con il codice di librerie e runtime che chiama: il tempo che una modifica può recuperare). |
| **Servizi profilati** | Ogni servizio profilato, i più impegnati per primi, ciascuno con dove va il suo tempo: il suo codice che occupa di più. Con più servizi e nessuno scelto, questa scheda viene per prima. I thread del kernel che il profiler eBPF campiona sono nascosti. |

### Leggere un flame graph

Un flame graph unisce tutti i profili dell'intervallo in un'unica immagine. Ogni barra è una funzione: più è larga, più grande è la sua quota di tempo, e le barre sotto sono le funzioni che chiama. **Come leggerlo**, accanto al titolo del grafico, lo spiega sulla pagina.

- **Proprio** è il tempo nel codice proprio di una funzione, e **Totale** aggiunge tutto ciò che chiama. Una barra larga con poco sotto fa il lavoro da sola: iniziate da lì.
- I colori dicono di chi è il codice di una barra: **Il tuo codice** (arancione), **Libreria** (blu), **Runtime** (grigio), **Sistema** (viola) e **Nessun simbolo** (grigio chiaro). L'elenco accanto al grafico usa le stesse parole.
- Una barra mostra il nome breve di una funzione, come `aggregate.(*Builder).Sum`. Passateci sopra per il nome completo, il file e le quote proprio e totale.
- Fate clic su una barra per ingrandirla e premete Esc per tornare indietro.

### Codice senza simboli

Il codice nativo compilato senza simboli arriva al profiler solo come indirizzi, come `0x270675`. Il flame graph li raggruppa in un'unica barra **Nessun simbolo** sotto la funzione che li ha chiamati, e indica sotto il grafico quanta parte non ha simboli. Per vedere quelle funzioni per nome, conservate i simboli del binario: non rimuoveteli (per Go, togliete `-ldflags="-s -w"`; per C, C++ e Rust, compilate con le informazioni di debug), oppure installate il suo pacchetto di simboli di debug dove gira il profiler.

### Confrontare due intervalli

**Confronta con** stabilisce con cosa viene confrontato l'intervallo: **Il periodo precedente**, **La stessa ora di ieri**, **La stessa ora della settimana scorsa**, oppure un deploy in **Prima e dopo una modifica**. Si confrontano le quote, non i totali, quindi più traffico da solo non sposta nulla. Il titolo nomina la funzione la cui quota è cresciuta di più, e il vostro codice che è cresciuto; il flame graph diventa **Cosa è cambiato**, dove i frame rossi occupano una quota maggiore dopo e quelli verdi una minore; e **Funzioni cambiate** elenca la quota di ogni funzione prima e dopo.

### Una funzione

Fate clic su una funzione per aprirne il pannello: la sua quota come **Proprio**, **Totale** e **Il tuo codice**, **Chi la chiama** e **Cosa chiama**, un link al suo file e alla sua riga nel vostro repository quando ne è collegato uno, e **Evidenzia nel flame graph**. Per una funzione di una libreria o del runtime, il pannello nomina la funzione del vostro codice che la chiama, dove una modifica può renderla più economica. Un link sotto le quote imposta un avviso sulla quota della funzione, sopra quanto occupa oggi: vedete [Monitor profili](/docs/monitor/profiles-monitor).

Quando una funzione del vostro codice occupa almeno il 5% del tempo o della memoria del profilo, o la sua quota è cresciuta di 3 punti o più rispetto all'intervallo con cui è confrontata, il pannello offre **Correggi con l'IA**: OneUptime AI avvia un'attività nel repository che contiene la funzione, con il profilo come prova, e apre una pull request da rivedere (vedete [Code](/docs/ai/ai-agent)). Servono almeno 100 campioni nell'intervallo, 20 dei quali della funzione. OneUptime AI legge i profili anche nelle sue risposte e nelle indagini, quindi potete chiedergli quali funzioni usano più tempo CPU.

### Un singolo profilo

**Tutti i profili** elenca ogni caricamento. La pagina di un profilo ha tre viste:

| Vista | Cosa mostra |
| --- | --- |
| **Flame graph** | Ogni barra è una funzione dello stack di chiamate, e la sua larghezza è proporzionale al tempo o alle risorse consumati. Fate clic su una funzione per ingrandirla e vederne chiamanti e chiamate. |
| **Top functions** | Le funzioni del profilo, ordinate per tempo proprio o totale. **Solo il mio codice** nasconde i frame delle librerie. |
| **Differenza dalla baseline** | Il profilo confrontato con un periodo precedente (**rispetto a 1 ora fa**, **rispetto a ieri** o **rispetto alla scorsa settimana**), con le funzioni **Più peggiorate** e **Più migliorate**. |

**Scarica pprof** salva il profilo per strumenti locali come `go tool pprof`.

### Correlazione con le tracce

Quando un profilo contiene ID di traccia e di span (per esempio come etichette di campione `trace_id` / `span_id`), potete passare direttamente da uno span lento di una traccia al profilo CPU o di memoria corrispondente per capire esattamente quale codice era in esecuzione, e **Apri la traccia collegata** fa il percorso inverso.

La scheda **Campioni di profilo** di uno span include anche i campioni collegati agli span annidati sotto di esso, perché i profiler spesso attribuiscono il tempo CPU di una richiesta a uno span figlio anziché allo span della richiesta stessa.

La pagina di una traccia rimanda anche al Profiler sul servizio della traccia, per i 15 minuti prima e dopo, quando quel servizio era profilato in quel momento, e la pagina **Profili** di un servizio o di un host apre il Profiler su quel servizio o host.

## Trovare e correggere il codice lento con l'IA

Ogni ora OneUptime esamina i profili di ogni servizio alla ricerca del tuo codice che occupa una quota ampia o crescente del tempo del servizio, e registra ciò che trova come insight IA, con le prove. Poi OneUptime AI analizza ciascuno di quelli che persistono e apre una pull request che alleggerisce il codice quando la correzione è attiva. Non viene mai unito nulla: il tuo team revisiona ogni pull request.

Una funzione del tuo codice viene registrata quando il suo servizio ha inviato almeno 500 campioni nell'ultima ora, la funzione almeno 50 di essi, e:

- occupa almeno il 10% del tempo CPU o del tempo reale del servizio nell'ultima ora, oppure
- la sua quota è cresciuta di 5 punti o più rispetto alla stessa ora del giorno prima, fino ad almeno il 5%.

Ogni ora OneUptime legge a fondo fino a dieci servizi e registra al massimo due funzioni di ciascuno. Se più servizi hanno inviato abbastanza campioni, le ore successive proseguono con quelli letti da più tempo, e un servizio non ancora letto viene per primo.

### Attivarlo

**Prodotti → Profili → IA → Impostazioni** contiene due interruttori: **Trova il codice lento**, attivo per impostazione predefinita per ogni progetto (di sola lettura; non modifica alcun codice), e **Correggi il codice lento con pull request**, disattivato finché non lo attivi. Con **Abilita IA** disattivato, il codice lento viene ancora trovato, ma OneUptime AI non ne fa nulla. Per aprire pull request, OneUptime AI ha bisogno di un repository collegato in [Codice](/docs/ai/ai-agent): la pagina dice prima cosa manca. Il codice di ogni repository viene modificato sul Runner che il repository sceglie in Codice.

OneUptime AI apre da solo al massimo 5 pull request al giorno (UTC), per tutta la telemetria che corregge, una per rilevamento, e mai più del limite di pull request IA aperte di un repository.

### Regole IA

Senza regole, OneUptime AI analizza tutto il codice lento che trova e apre una pull request per ciascuno mentre la correzione è attiva. Le **Regole IA** in **Altre impostazioni** lo restringono, in tre passaggi:

| Passaggio | Cosa decide |
| --- | --- |
| **Corrispondenza** | Quali servizi: quelli scelti, quelli con determinate etichette o quelli il cui nome corrisponde a un modello. |
| **Indagare** | **Subito**, oppure **Solo se ancora trovato dopo un'attesa**: il codice lento che scompare durante l'attesa non viene analizzato. |
| **Correzione** | **Non correggere**, **Chiedi prima di correggere** o **Correggi senza chiedere**. Chiedere prima lascia la pull request a una persona: il rilevamento offre **Correggi con l'IA**. |

In **Altri campi** una regola sceglie i repository di codice, i server MCP e il provider LLM che OneUptime AI può usare per essa. Se non se ne sceglie nessuno, può usarli tutti, e il provider LLM predefinito del progetto. Il suo **Contesto IA** contiene [note su ciò a cui corrisponde](/docs/ai/ai-context#le-note-proprie-di-una-regola-ia), che OneUptime AI legge dopo quelle del progetto.

### Vedere cosa ha fatto

- **Prodotti → Profili → IA → Insight** elenca il codice lento trovato, ogni rilevamento con le sue prove e **Apri in Profili**.
- **Prodotti → Profili → IA → Attività** elenca ogni indagine e ogni pull request, dalla più recente, con lo stato di ciascuna e ciò che ogni indagine ha trovato. Una pull request dice come sta ora la sua attività in Code: una correzione richiesta di nuovo con Riprova dopo un errore non risulta più non riuscita e mostra la pull request che ha aperto.
- In Codice, l'attività indica che l'ha avviata OneUptime, con un link al suo rilevamento, e la pull request spiega perché è stata aperta.

## Conservazione dei dati

I profili vengono conservati per la durata della conservazione della telemetria del vostro progetto: **Impostazioni del progetto → Telemetria e APM → Conservazione dei dati** imposta la **Conservazione predefinita (giorni)**, 15 giorni se non la cambiate. I dati vengono eliminati automaticamente alla fine del periodo di conservazione. I piani che includono eccezioni alla conservazione possono anche tenere i profili più o meno a lungo rispetto al resto della telemetria, o impostare la conservazione per singolo servizio nella pagina **Impostazioni** del servizio.

## Passaggi successivi

:::cards
- [Monitor profili](/docs/monitor/profiles-monitor): Ricevere avvisi sui profili che i vostri servizi inviano, per numero e tipo.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Inviare le tracce a cui sono collegati i vostri profili.
- [Agent Kubernetes](/docs/telemetry/kubernetes-agent): Profilare un intero cluster con il profiler eBPF dell'agente.
:::
