# Osservabilità IA / LLM

Leggi ogni conversazione avuta dalla tua IA, riproducila così come è avvenuta e vieni avvisato quando risponde male. OneUptime costruisce tutto a partire da OpenTelemetry standard: se la tua app invia span con le **convenzioni semantiche GenAI** (`gen_ai.*`), ottieni conversazioni, avvisi, utilizzo e costi, senza un SDK proprietario.

:::cards
- [Tre vie d'ingresso](#tre-vie-dingresso): Le tue app, i tuoi account dei provider di IA e gli strumenti di IA della tua azienda.
- [Configuralo](#configuralo-in-cinque-passaggi): Cinque passaggi, dal primo span alle risposte segnalate.
- [Riproduci una conversazione](#leggi-e-riproduci-una-conversazione): Leggi una chat come l'ha vista la persona, al ritmo in cui è avvenuta.
- [Ricevi avvisi](#vieni-avvisato-quando-lia-risponde-male): Avvisi pronti per le risposte che falliscono, vengono rifiutate, troncate, segnalate o sono lente.
- [Tieni d'occhio la spesa](#guarda-chi-spende-cosa): Il costo per persona, team, modello e app, con budget giornalieri.
:::

## Come funziona

La strumentazione GenAI della tua app esporta ogni chiamata al modello come uno span OpenTelemetry. Quando lo span arriva, OneUptime legge i suoi attributi `gen_ai.*`, controlla se la risposta ha problemi, calcola il costo della chiamata e la archivia nella sua conversazione.

```mermaid title="Dalle chiamate di IA della tua app a OneUptime"
flowchart TB
    app["Strumentazione GenAI<br/>della tua app"] -->|"Span via OTLP"| ingest["Acquisizione OneUptime"]
    ingest --> check["Controlla la risposta,<br/>calcola il costo"]
    ingest --> group["Trova la conversazione<br/>della chiamata"]
    check --> tabs["Conversazioni, Chiamate,<br/>Utilizzo, Avvisi, Budget"]
    group --> tabs
```

Apri **Prodotti → Osservabilità LLM**, sotto **Osservabilità**. Il prodotto ha sette schede:

| Scheda | Cosa mostra |
| --- | --- |
| **Conversazioni** | Ogni conversazione avuta dalla tua IA, prima quelle che richiedono attenzione. Sopra l'elenco: conversazioni, risposte dell'IA, quante richiedono attenzione, costo e il tempo di risposta tipico. |
| **Chiamate** | Ogni chiamata di modello, embedding, agente e strumento. Filtra per servizio, provider, modello, operazione, persona, team, conversazione o stato; una chiamata non riuscita indica il suo errore sotto il suo stato. Fai clic su una chiamata per aprirla nel visualizzatore di tracce. |
| **Utilizzo** | Chiamate, token e costo di un intervallo di tempo, ordinati per dipendente, team, modello, provider o app; in **Account provider**, ciò che è stato addebitato ai tuoi account collegati. |
| **Avvisi** | Avvisi pronti per quando l'IA risponde male, e i tuoi monitor IA / LLM. |
| **Budget** | Limiti di costo giornalieri, pubblicati come metriche su cui impostare avvisi. |
| **Prezzi** | I tuoi prezzi per i modelli che il listino integrato non conosce. |
| **Collega** | Le tre vie d'ingresso, una accanto all'altra, ognuna spuntata appena inizia a funzionare. |

Nel visualizzatore di tracce, lo span di ogni chiamata di IA ha anche una scheda **LLM**: provider, modello, token, costo, parametri della richiesta, e il prompt e la risposta.

## Tre vie d'ingresso

Tutte e tre sono in **Prodotti → Osservabilità LLM → Collega**. Usane una, due o tutte: tutto arriva nelle stesse **Conversazioni**, **Utilizzo**, **Avvisi** e **Budget**.

| Via d'ingresso | Cosa ottieni | Come |
| --- | --- | --- |
| **Le tue app** | Ogni chiamata di IA mentre avviene: la conversazione, la persona, il prompt e la risposta, token, costo ed errori | OpenTelemetry dal tuo codice o da un gateway, in cinque passaggi |
| **I tuoi account dei provider di IA** | Cosa ha consumato e quanto è costato ogni account OpenAI, Anthropic, Azure, Bedrock, Vertex AI o Cursor, per giorno o per ora | Una credenziale di sola lettura e nessun codice: [Account dei provider di IA](/docs/telemetry/ai-provider-accounts) |
| **Gli strumenti di IA della tua azienda** | Cosa chiedono le tue persone a Claude Enterprise o Microsoft 365 Copilot, per persona | Una credenziale di sola lettura e nessun codice: [Strumenti di IA aziendali](/docs/telemetry/ai-company-tools) |

Gli account dei provider e gli assistenti di programmazione portano utilizzo e costo, mai una chiamata: riempiono **Utilizzo**, e **Conversazioni** e **Chiamate** restano vuote finché le tue app non inviano le loro chiamate di IA o non si collega uno strumento di IA dell'azienda. [Verifica cosa arriva](#verifica-cosa-arriva) mostra quale via porta cosa.

## Verifica cosa arriva

La **Verifica della configurazione** in cima a **Collega** dice cosa porta ogni via in questo momento, e **Verifica di nuovo** la rilegge. Un elenco vuoto di **Conversazioni** o **Chiamate** si apre con lo stesso risultato, e un pulsante per il passo successivo.

| Cosa trova | Cosa fare |
| --- | --- |
| Nessuna app ha inviato una chiamata di IA | [Invia le chiamate di IA](#invia-le-chiamate-di-ia): gli account dei provider collegati portano utilizzo e costo giorno per giorno, mai una chiamata |
| Un'app chiama l'API di un provider di IA e nessuna strumentazione GenAI la registra | Aggiungine una per il linguaggio dell'app: la verifica ha trovato gli span client HTTP dell'app verso `api.openai.com`, `*.openai.azure.com`, `*.services.ai.azure.com` o l'API di un altro provider di IA |
| Le chiamate arrivano senza prompt né risposte | [Registra cosa è stato detto](#registra-cosa-è-stato-detto), sugli span o come eventi di log |
| Prompt e risposte arrivano come eventi di log | Niente: le conversazioni li leggono, e chi può leggere i log dell'app può leggerli anche nella pagina **Log** |
| Le chiamate sono appena fuori dall'intervallo | L'elenco propone l'intervallo che contiene la più recente |
| Un account del provider non legge alcun utilizzo | La sua riga indica l'ultimo giorno con utilizzo, o il primo giorno letto; una connessione Azure che non trova risorse ha bisogno di Monitoring Reader dove si trovano le risorse |

## Prima di iniziare

- Un progetto OneUptime in cui puoi creare una chiave di acquisizione della telemetria.
- Un'app che chiama un modello, e una strumentazione GenAI per il suo linguaggio: **OpenLLMetry** (Traceloop), **OpenInference** (Arize), il **Vercel AI SDK**, o le strumentazioni OpenTelemetry per OpenAI, Anthropic e Gemini.

> [!TIP]
> Il traffico verso i modelli che passa da un gateway come LiteLLM o Portkey si può esportare dal gateway invece che da ogni app: vedi [Gateway IA](/docs/telemetry/ai-gateways). Per gli assistenti di programmazione usati dai tuoi ingegneri, vedi [Assistenti di programmazione IA](/docs/telemetry/ai-coding-assistants).

## Configuralo in cinque passaggi

Il primo passaggio è tutto ciò che serve per vedere le chiamate. Ogni passaggio successivo mostra di più.

:::steps
### Invia le chiamate di IA

In **Le tue app**, dentro **Collega**, scegli una chiave di acquisizione o creane una, e copia lo snippet per il tuo linguaggio con il tuo endpoint e la tua chiave già inseriti. Oppure crea una chiave in **Impostazioni del progetto → Telemetria e APM → Chiavi di acquisizione** (l'[avvio rapido di OpenTelemetry](/docs/telemetry/open-telemetry#creare-una-chiave-di-acquisizione) ti guida) e punta la tua strumentazione verso OneUptime:

:::tabs
@tab Python
```bash
pip install traceloop-sdk opentelemetry-exporter-otlp
```

```python
from traceloop.sdk import Traceloop

Traceloop.init(
    app_name="my-ai-agent",
    api_endpoint="https://oneuptime.com/otlp",
    headers={"x-oneuptime-token": "YOUR_INGESTION_TOKEN"},
)
# Your OpenAI, Anthropic and LangChain calls are now traced.
```
@tab Node.js
```bash
npm install @traceloop/node-server-sdk
```

```typescript
import * as traceloop from "@traceloop/node-server-sdk";

traceloop.initialize({
  appName: "my-ai-agent",
  baseUrl: "https://oneuptime.com/otlp",
  headers: { "x-oneuptime-token": "YOUR_INGESTION_TOKEN" },
});
```
@tab .NET
```bash
dotnet add package OpenTelemetry.Extensions.Hosting
dotnet add package OpenTelemetry.Exporter.OpenTelemetryProtocol
```

```csharp
// Before any OpenAI or Azure OpenAI client is created:
AppContext.SetSwitch("OpenAI.Experimental.EnableOpenTelemetry", true);

builder.Services.AddOpenTelemetry()
    .WithTracing(tracing => tracing.AddSource("OpenAI.*").AddOtlpExporter())
    .WithMetrics(metrics => metrics.AddMeter("OpenAI.*").AddOtlpExporter());
```
@tab Java
```bash
curl -L -O https://github.com/open-telemetry/opentelemetry-java-instrumentation/releases/latest/download/opentelemetry-javaagent.jar
java -javaagent:opentelemetry-javaagent.jar -jar my-ai-agent.jar
```
@tab OpenTelemetry SDK
```bash
export OTEL_EXPORTER_OTLP_ENDPOINT="https://oneuptime.com/otlp"
export OTEL_EXPORTER_OTLP_HEADERS="x-oneuptime-token=YOUR_INGESTION_TOKEN"
export OTEL_EXPORTER_OTLP_PROTOCOL="http/protobuf"
export OTEL_SERVICE_NAME="my-ai-agent"
```
:::

Ognuno traccia allo stesso modo le chiamate a OpenAI, Azure OpenAI e Microsoft Foundry. Su .NET e Java, imposta anche le variabili della scheda OpenTelemetry SDK: le librerie OpenAI e Azure.AI.OpenAI tracciano le loro chiamate una volta attivato il loro interruttore, e l'agente Java traccia l'SDK Java di OpenAI.

Ospiti OneUptime in proprio? Usa `https://YOUR-ONEUPTIME-HOST/otlp` al posto di `https://oneuptime.com/otlp`. Chiama il tuo modello una volta, e la chiamata compare in **Chiamate**.

### Registra cosa è stato detto

Una conversazione mostra cosa hanno chiesto le persone e cosa ha risposto l'IA solo se la tua strumentazione lo registra. OpenLLMetry registra prompt e risposte a meno che tu non imposti `TRACELOOP_TRACE_CONTENT=false`. Le strumentazioni OpenTelemetry li registrano solo se lo chiedi:

```bash
export OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT=true
```

Le strumentazioni OpenTelemetry più recenti accettano `span_only`, `event_only` o `span_and_event` al posto di `true`. Senza contenuto registrato, una conversazione mostra comunque i suoi tempi, il suo costo e i suoi problemi. I prompt possono contenere dati sensibili: [Privacy e oscuramento](#privacy-e-oscuramento) mostra come mascherarli prima che vengano salvati.

Le conversazioni leggono ciò che è registrato sullo span della chiamata, e gli eventi di log che l'app invia con gli id di traccia e di span della chiamata. La strumentazione OpenTelemetry per Python lo registra sullo span con `span_only`; le strumentazioni per JavaScript e Java, e quella per Python con `true` o `event_only`, lo inviano come eventi di log, che arrivano a OneUptime con i log dell'app. L'SDK AI Inference di Azure lo registra sullo span con `AZURE_TRACING_GEN_AI_CONTENT_RECORDING_ENABLED=true`, Microsoft.Extensions.AI con `EnableSensitiveData`; la libreria OpenAI per .NET non registra nulla.

### Raggruppa le chiamate in conversazioni

Un'app di chat fa una chiamata al modello per turno. Imposta `gen_ai.conversation.id` (o `session.id`) sull'id della tua chat in ogni chiamata di IA, e ogni chat compare come un'unica conversazione, per quante chiamate e tracce abbia richiesto. Con OpenLLMetry, impostalo una volta per richiesta:

```python
from traceloop.sdk import Traceloop

Traceloop.set_association_properties({
    "session_id": chat.id,
    "user_email": user.email,
})
```

Con il Vercel AI SDK, passa l'id della chat come `experimental_telemetry: { metadata: { sessionId } }`. Le chiamate senza id di conversazione compaiono comunque, una richiesta (una traccia) alla volta.

### Indica chi ha chiesto

Imposta `user.id` o `user.email` in ogni chiamata di IA (la proprietà di associazione qui sopra imposta l'email). Ogni conversazione mostra allora con chi è avvenuta, puoi cercare nell'elenco per persona, e la scheda **Utilizzo** ordina la spesa per dipendente. [Attribuzione a dipendenti e team](/docs/telemetry/ai-coding-assistants#attribuzione-a-dipendenti-e-team) elenca ogni chiave di identità che OneUptime legge.

### Segnala le risposte sbagliate

OneUptime controlla ogni risposta appena arriva e segna cosa è andato storto:

| Problema | Cosa significa | Rilevato da |
| --- | --- | --- |
| Fallita | La chiamata è finita con un errore, quindi non è arrivata nessuna risposta | Lo stato dello span Error, `error.type`, o un motivo di fine `error` |
| Rifiutata | L'IA si è rifiutata, o un filtro di sicurezza ha bloccato la risposta | Un motivo di fine di rifiuto o di sicurezza (`content_filter`, `refusal`, `SAFETY` e simili), un rifiuto nella risposta, o una risposta che inizia con un rifiuto standard in inglese |
| Troncata | La risposta si è fermata al limite di token | Un motivo di fine `length`, `max_tokens` o `MAX_TOKENS` |
| Vuota | Nessun testo e nessuna chiamata a strumenti | Contenuto registrato che non contiene nulla, o 0 token di output |
| Segnalata | Una valutazione inviata dalla tua app ha detto che la risposta era sbagliata | Un evento `gen_ai.evaluation.result` |

Le prime quattro non richiedono nulla da parte tua. Per segnalare una risposta che il tuo guardrail, la tua valutazione o un pulsante pollice verso rifiuta, aggiungi un evento `gen_ai.evaluation.result` allo span della risposta, mentre lo span è aperto, con `gen_ai.evaluation.score.label` impostato a `fail`:

```python
from opentelemetry import trace

trace.get_current_span().add_event(
    "gen_ai.evaluation.result",
    {
        "gen_ai.evaluation.name": "relevance",
        "gen_ai.evaluation.score.label": "fail",
        "gen_ai.evaluation.explanation": "The answer is about another product.",
    },
)
```

Anche etichette come `incorrect`, `wrong`, `unhelpful`, `toxic`, `unsafe` e `hallucination` contano come fallimento. OneUptime non invia mai le tue conversazioni a un'altra IA per giudicarle: ogni controllo legge solo ciò che la chiamata stessa porta.
:::

## Leggi e riproduci una conversazione

Una conversazione si apre per intero, come una app di chat mostra la sua cronologia: ciò che ha detto la persona a destra, le risposte dell'IA a sinistra con modello, ora, token e costo, le chiamate a strumenti in mezzo, e ciò che è andato storto segnato dove è successo. **Dettagli** sotto una risposta mostra perché si è fermata, le sue valutazioni e un link alla chiamata in Tracce.

La barra in basso riproduce la conversazione come l'ha vissuta la persona:

| Controllo | Cosa fa |
| --- | --- |
| **Riproduci di nuovo** | Riproduce la conversazione dal primo messaggio, al ritmo in cui è avvenuta. "L'IA sta rispondendo…" conta il tempo mentre una risposta è in arrivo. Fai clic sull'ora di un messaggio per riprodurre da lì. |
| **Salta le attese** | Attivo per impostazione predefinita: accorcia ogni silenzio più lungo di 3 secondi. |
| `1x` | Cambia la velocità: 1x, 2x, 4x o 8x. |
| **K**, **J** o **←**, **L** o **→** | Riproduci o metti in pausa, torna indietro di un messaggio, vai avanti di un messaggio. |

L'indirizzo della pagina conserva il messaggio a cui si è fermata una riproduzione (`?step=`), così un link che condividi si apre su quel momento.

## Vieni avvisato quando l'IA risponde male

La scheda **Avvisi** elenca gli avvisi che servono alla maggior parte delle app di IA. Sceglierne uno apre **Crea monitor** già compilato, e puoi cambiare qualsiasi cosa prima di salvare:

| Avviso | Quando ti avvisa | Gravità |
| --- | --- | --- |
| Le risposte vanno male | Più del 5% delle risposte in 15 minuti fallisce, viene rifiutato, troncato, è vuoto o segnalato | Avviso |
| Le chiamate all'IA falliscono | Più del 10% delle chiamate al modello in 5 minuti termina con un errore | Critical |
| L'IA rifiuta di rispondere | Più del 5% delle risposte in 30 minuti sono rifiuti | Avviso |
| Le risposte vengono troncate | 3 o più risposte in 30 minuti si fermano al limite di token | Avviso |
| Le risposte vengono segnalate | Una valutazione segna una risposta come sbagliata | Avviso |
| Le risposte sono lente | Più del 10% delle risposte in 15 minuti impiega più di 30 secondi | Avviso |
| L'IA smette di rispondere | L'IA non dà alcuna risposta per 30 minuti | Critical |

Gli avvisi su una quota di risposte aspettano anche almeno 3 risposte sbagliate, così una risposta sbagliata su due non chiama nessuno. Un avviso Critical prende la gravità di avviso più alta del tuo progetto e un avviso Warning quella successiva: High e Low in un progetto nuovo.

Ogni avviso è un monitor **IA / LLM**. Le sue impostazioni dicono cosa conta come risposta sbagliata (**Considera problematica una risposta quando**, **Oppure richiede più di (secondi)**), quanto indietro guarda ogni controllo (**Finestra temporale**, 15 minuti per impostazione predefinita), quali **App** osserva e, sotto **Altri campi**, quale **Modello**. Un'**Anteprima** mostra cosa conterebbe il monitor in questo momento. I suoi criteri confrontano tre numeri: **Risposte problematiche dell'IA (in %)**, **Risposte problematiche dell'IA** e **Risposte dell'IA**.

Un avviso pronto genera un avviso che si risolve da solo, e mostra il monitor come **Degraded** finché le risposte sono sbagliate. Il suo incidente è compilato ma disattivato: attivalo per chiamare qualcuno.

## Guarda chi spende cosa

La scheda **Utilizzo** mostra le chiamate, i token e il costo di un intervallo di tempo (gli ultimi 7 giorni, se non ne scegli un altro), e una tabella dei primi 25 secondo una di cinque suddivisioni: **Dipendente**, **Team**, **Modello**, **Provider** e **Applicazione / Servizio**. Le chiamate che non nominano nessuno vengono contate in **Non attribuito**, mai scartate. Il tasso di errore sotto **Chiamate IA** apre **Chiamate** sulle chiamate dell'intervallo non riuscite, con **Stato** su **Errore**.

Queste sono **Le tue chiamate IA**. Scegli invece **Account provider** per vedere cosa è stato addebitato ai tuoi account OpenAI, Anthropic, Azure, Bedrock, Vertex AI e Cursor collegati: vedi [Account dei provider di IA](/docs/telemetry/ai-provider-accounts#vedere-lutilizzo). Le due cose non vengono mai sommate.

Persone e team vengono dagli attributi di identità della chiamata: vedi [Attribuzione a dipendenti e team](/docs/telemetry/ai-coding-assistants#attribuzione-a-dipendenti-e-team).

### Ogni servizio è conteggiato da ciò che invia

L'utilizzo dell'IA arriva in due forme. Gli span GenAI sono chiamate IA: uno per chiamata, con il suo modello, i suoi token e il suo costo. Le metriche GenAI sono metriche di utilizzo: contatori di token e di costo che la maggior parte degli assistenti di programmazione invia al posto degli span, e alcune strumentazioni accanto ai loro span, per le stesse chiamate. Sommarle conterebbe quelle chiamate due volte, quindi OneUptime conteggia ogni servizio da una sola delle due: i suoi token dalle sue chiamate IA quando riportano token, altrimenti dalle sue metriche di utilizzo, e il suo costo allo stesso modo, a parte. Un assistente di programmazione che invia solo metriche viene così conteggiato accanto alle app che inviano span, nello stesso progetto, e un'app che invia entrambi viene conteggiata una volta.

```mermaid title="Da dove vengono i token o il costo di un servizio"
flowchart TB
    spans{"Le sue chiamate IA<br/>lo riportano?"}
    spans -->|"Sì"| fromSpans["Conteggiato dalle<br/>chiamate IA"]
    spans -->|"No"| metrics{"Le sue metriche<br/>di utilizzo<br/>lo riportano?"}
    metrics -->|"Sì"| fromMetrics["Conteggiato dalle<br/>metriche di utilizzo"]
    metrics -->|"No"| nothing["Niente<br/>da conteggiare"]
```

| Dove | Dalle chiamate IA | Dalle metriche di utilizzo |
| --- | --- | --- |
| Token di input e di output | I token di ogni chiamata al modello, una volta | I token di un servizio, quando le sue chiamate IA non ne riportano |
| Costo (USD) | Il costo di ogni chiamata al modello, una volta | Il costo di un servizio, quando le sue chiamate IA non ne riportano, con il costo in micro-USD di Codex convertito in USD |
| Chiamate IA | Ogni chiamata IA, come le elenca **Chiamate** | Mai: una metrica non conta chiamate |
| Tabelle **Dipendente**, **Team**, **Modello**, **Provider**, **Applicazione / Servizio** | Le chiamate, i token e il costo di ogni riga | I token e il costo dei servizi conteggiati dalle metriche, sotto la persona, il team, il modello o il provider che i loro punti nominano |
| Conversazioni | Costruite dalle chiamate IA | Mai |

Sotto ogni valore, la scheda Utilizzo dice da dove viene: **Dalle chiamate IA**, **Dalle metriche di utilizzo**, oppure **Dalle chiamate IA e dalle metriche di utilizzo** quando alcuni servizi hanno inviato chiamate e altri metriche. Una riga della tabella conteggiata dalle metriche di utilizzo lo dice sotto il suo nome, e la sua cella delle chiamate mostra `—` quando non ha alcuna chiamata IA, perché una metrica non ha dettagli per chiamata; l'intestazione della tabella nomina i servizi conteggiati dalle metriche di utilizzo, tranne in **Applicazione / Servizio**, le cui righe sono i servizi stessi. Una metrica di utilizzo che non nomina alcun servizio viene conteggiata in **Servizio sconosciuto**, un servizio come un altro. Se il tuo ruolo può leggere le tracce ma non le metriche, le metriche di utilizzo vengono escluse, e la tabella lo dice.

Ogni chiamata al modello viene conteggiata una volta. Un'esecuzione di agente, o lo span di un framework attorno allo span dell'SDK, ripete spesso i token e il costo delle chiamate che contiene: i token di uno span, o il suo costo, restano fuori ovunque una chiamata al suo interno li riporti, e un'esecuzione di agente conserva i propri valori quando nessuna chiamata al suo interno li riporta. I budget e l'elenco **Conversazioni** contano allo stesso modo, mentre **Chiamate** elenca ogni span con i propri valori.

Una metrica di token o di costo è un contatore. I punti di un contatore delta vengono sommati; un contatore cumulativo, il predefinito degli SDK OpenTelemetry, conta di quanto è cresciuto nell'intervallo, ogni serie a sé, così un totale progressivo esportato ogni minuto viene contato una volta, e un calo viene letto come una ripartenza da 0, come lo legge `increase()` di Prometheus. I budget contano le metriche GenAI allo stesso modo.

## Quanto costa una chiamata

Un costo riportato dalla tua strumentazione (`gen_ai.usage.cost`) viene usato così com'è, anche quando è 0. Quando non ne viene riportato nessuno, OneUptime lo stima all'arrivo dello span, dai suoi conteggi di token e da un listino integrato per i modelli più comuni di OpenAI, Anthropic, Google Gemini, Mistral, DeepSeek, xAI, Cohere, Amazon Nova e Meta Llama. Il prezzo si cerca prima per il modello servito, poi per il modello richiesto.

Ogni modello ha il proprio prezzo, qualunque forma abbia il suo id: `gpt-4o-2024-08-06` è GPT-4o, e `claude-opus-4-5-20251101`, `us.anthropic.claude-opus-4-5-20251101-v1:0`, `claude-opus-4-5@20251101` e `anthropic/claude-opus-4.5` sono tutti Claude Opus 4.5. Una versione più recente non prende mai il prezzo di un modello più vecchio: un modello che il listino non conosce non viene mai indovinato, e il suo costo resta 0 finché non gli dai un prezzo.

I token che uno span indica come letti dalla cache dei prompt del fornitore o scritti in essa hanno le tariffe di cache del fornitore, le scritture la tariffa di 5 minuti, e un modello che fa pagare di più un prompt lungo, come Claude Haiku 5.5 oltre 100.000 token, ha il prezzo secondo la lunghezza del suo prompt. Le stime sono prezzi di listino: sconti batch, modalità veloci e sovrapprezzi regionali non vengono applicati.

Per dare tu un prezzo a un modello (una tariffa negoziata, un modello con fine-tuning o un modello che ospiti tu), aggiungilo nella scheda **Prezzi**, in **Prezzi LLM personalizzati**: un **Prefisso del modello**, un **Prezzo input (USD per 1M di token)** e un **Prezzo output (USD per 1M di token)**. Vince il prefisso corrispondente più lungo tra i tuoi prezzi e il listino integrato; a parità, vince il tuo prezzo. Il tuo prezzo vale per ogni token di input, in cache o no. Un prezzo si applica alle chiamate che arrivano pochi secondi dopo il salvataggio; le chiamate già salvate mantengono il loro costo.

## Budget di costo giornalieri

Un budget segue la spesa di un giorno, in USD, sul giorno UTC. Ogni 15 minuti OneUptime somma la spesa di IA della giornata (ogni servizio dalle sue chiamate IA, o dalle sue metriche di costo quando le sue chiamate non riportano alcun costo), la mostra sul budget e pubblica due metriche. Un budget il cui **Conta la spesa da** è **Account provider** conta invece ciò che è stato addebitato ai tuoi account collegati: vedi [Account dei provider di IA](/docs/telemetry/ai-provider-accounts#budget-e-avvisi).

| Metrica | Cos'è |
| --- | --- |
| `oneuptime.llm.budget.spend.usd` | La spesa della giornata finora, in USD |
| `oneuptime.llm.budget.percent.used` | La spesa come percentuale del limite giornaliero |

Entrambe portano `oneuptime.llm.budget.id` e `oneuptime.llm.budget.name`, e l'ambito del budget quando ne ha uno.

:::steps
### Crea il budget

Nella scheda **Budget**, fai clic su **Crea: LLM Cost Budget**. Dagli un nome e un **Budget giornaliero (USD)**, e lascia vuoto l'ambito per tutto il progetto, oppure scegli un **Servizio (facoltativo)**, un **Provider LLM (facoltativo)** o un **Modello LLM (facoltativo)**. Più budget possono sorvegliare ambiti diversi.

### Imposta un avviso

Crea un [monitor metriche](/docs/monitor/metrics-monitor) su `oneuptime.llm.budget.percent.used`, filtrato per `oneuptime.llm.budget.id` (il nome cambia quando rinomini il budget). Aggiungi un criterio `>= 80` che genera un avviso di livello warning e uno `>= 100` che genera un avviso critico.

### Allarga la finestra

Imposta la finestra mobile del monitor a 30 minuti. Un budget pubblica un punto ogni 15 minuti, quindi la finestra predefinita di 1 minuto non troverebbe nulla tra due punti.
:::

Un avviso di budget può anche avviare un flusso di lavoro che ferma un agente fuori controllo: vedi [Circuit breaker per agenti IA](/docs/telemetry/ai-agent-circuit-breaker).

## Dashboard e avvisi sulle metriche

Le metriche GenAI come `gen_ai.client.token.usage` e `gen_ai.client.operation.duration` arrivano come normali metriche OpenTelemetry. Rappresentale in una [dashboard](/docs/dashboards/index), o imposta avvisi su di esse con un [monitor metriche](/docs/monitor/metrics-monitor), per esempio quando il p95 di `gen_ai.client.operation.duration` supera una soglia, raggruppato per modello.

## Privacy e oscuramento

Le chiamate di IA vengono salvate come span di traccia, quindi le **Regole di mascheramento** e i **Filtri di scarto** delle tracce si applicano anche a loro: maschera un attributo, o scarta uno span, prima che venga salvato. Li trovi entrambi in **Tracce → Impostazioni**. La colonna dell'email del dipendente viene mascherata insieme all'attributo da cui è stata letta, quindi una regola che maschera le email copre anche questa.

Una persona nascosta da una regola di pulizia non viene mai mostrata come tale. **Conversazioni** e **Chiamate** mostrano l'id di una chiamata quando una regola ne ha nascosto l'email ma ha lasciato intatto l'id, e **Nascosto da una regola di pulizia** quando una regola ha nascosto tutti i nomi della chiamata, che li abbia oscurati, mascherati o sottoposti a hash. **Chiamate** mostra allo stesso modo un team nascosto da una regola.

Prompt e risposte inviati come eventi di log vengono salvati come log, quindi si applicano a loro le **Regole di mascheramento** e i **Filtri di scarto** dei log, in **Log → Impostazioni**: una regola che maschera le email nelle tracce non le maschera negli eventi di log. Una conversazione li mostra solo a chi può leggere anche i log di quell'app, e chi può leggerli li trova anche nella pagina **Log**.

In entrambi i casi, una regola legge ogni testo dentro una lista o un valore strutturato, come i messaggi che una strumentazione invia come lista invece che come testo JSON, e mantiene la forma del valore: un indirizzo email in un prompt viene mascherato ovunque si trovi. Vedi [Mascherare i dati sensibili](/docs/telemetry/drop-filters-and-scrub-rules#mascherare-i-dati-sensibili).

Le conversazioni si leggono con lo stesso permesso delle tracce: chi può leggere le tracce del progetto può leggerne le conversazioni, e nessun altro. Le conversazioni di uno strumento di IA aziendale sono l'eccezione: solo i Proprietari del progetto e gli Amministratori del progetto possono leggerle, a meno che la sua connessione non dica altrimenti ([Strumenti di IA aziendali](/docs/telemetry/ai-company-tools#privacy)).

## Attributi che OneUptime legge

OneUptime legge le convenzioni GenAI di OpenTelemetry, e le varianti usate da OpenLLMetry, OpenInference, il Vercel AI SDK e LiteLLM, così le librerie più diffuse funzionano così come sono. Per ogni valore, vince la prima chiave che lo span porta:

| Valore | Chiavi, nell'ordine in cui vengono provate |
| --- | --- |
| Provider | `gen_ai.system`, `gen_ai.provider.name`, `llm.system`, `llm.provider` |
| Operazione | `gen_ai.operation.name`, `llm.request.type`, `openinference.span.kind` |
| Modello richiesto | `gen_ai.request.model`, `llm.model_name`, `llm.request.model` |
| Modello servito | `gen_ai.response.model`, `llm.response.model` |
| Token di input | `gen_ai.usage.input_tokens`, `gen_ai.usage.prompt_tokens`, `llm.token_count.prompt`, `llm.usage.prompt_tokens` |
| Token di output | `gen_ai.usage.output_tokens`, `gen_ai.usage.completion_tokens`, `llm.token_count.completion`, `llm.usage.completion_tokens` |
| Token totali | `gen_ai.usage.total_tokens`, `llm.token_count.total`, `llm.usage.total_tokens` |
| Token letti dalla cache | `gen_ai.usage.cache_read.input_tokens`, `gen_ai.usage.cache_read_input_tokens`, `llm.token_count.prompt_details.cache_read` |
| Token scritti nella cache | `gen_ai.usage.cache_write.input_tokens`, `gen_ai.usage.cache_creation.input_tokens`, `gen_ai.usage.cache_creation_input_tokens`, `llm.token_count.prompt_details.cache_write` |
| Costo (USD) | `gen_ai.usage.cost`, `gen_ai.usage.cost_usd`, `gen_ai.usage.total_cost`, `llm.usage.total_cost`, `gen_ai.cost.total_cost`, `litellm.cost.total` |
| Conversazione | `gen_ai.conversation.id`, `session.id`, `langfuse.session.id`, `traceloop.association.properties.session_id`, `ai.telemetry.metadata.sessionId` |
| Agente | `gen_ai.agent.name`, `agent.name` |
| Strumento | `gen_ai.tool.name`, `tool.name`, `ai.toolCall.name` |
| Motivo di fine | `gen_ai.response.finish_reasons`, `gen_ai.response.finish_reason`, `llm.response.finish_reason`, `ai.response.finishReason` |
| Errore | `error.type` |

Uno span conta come chiamata di IA quando nomina un provider, un modello, un'operazione, un agente o uno strumento con una di queste chiavi, o porta un attributo che inizia con `gen_ai.`, `llm.`, `openinference.` o `traceloop.`. Un `session.id` o un `error.type` da solo non basta, perché li portano anche gli span comuni. I token totali sono input più output quando non viene riportato un totale. Le chiavi `gen_ai.usage.total_tokens` e `gen_ai.usage.cost` non fanno parte delle convenzioni, che non definiscono né l'una né l'altra; OneUptime le legge perché le strumentazioni più comuni le inviano.

Il provider viene salvato con il nome delle convenzioni, qualunque grafia arrivi: `az.ai.openai` e `azure_openai` come `azure.ai.openai`, `az.ai.inference` come `azure.ai.inference`, `OpenAI` come `openai`. Una chiamata che un SDK OpenAI chiama `openai` ma invia a un endpoint di Azure OpenAI o Microsoft Foundry, in base al suo `server.address` o al `gen_ai.openai.api_base` di OpenLLMetry, viene salvata come `azure.ai.openai`. **Chiamate** mostra il provider per nome, e la chiamata di un deployment Azure mostra il deployment richiesto con, sotto, il modello che l'ha servita e che ne fa il prezzo.

I token di input contano anche quelli in cache, come li contano le convenzioni: quando i conteggi di cache di uno span superano il suo conteggio di input, questo li ha lasciati fuori, e OneUptime li aggiunge. La beta delle tracce di Claude Code non invia chiavi `gen_ai.usage.*`: su uno span che nomina il suo modello, OneUptime legge i suoi `input_tokens`, `output_tokens`, `cache_read_tokens` e `cache_creation_tokens`, e aggiunge i due conteggi di cache a `input_tokens`, che li lascia fuori.

Le chiavi di identità (chi ha fatto la chiamata, e il suo team) sono elencate in [Attribuzione a dipendenti e team](/docs/telemetry/ai-coding-assistants#attribuzione-a-dipendenti-e-team).

### Da dove vengono letti prompt e risposte

La vista della conversazione legge i messaggi di una chiamata da, in quest'ordine:

- l'evento `gen_ai.client.inference.operation.details`;
- gli attributi `gen_ai.input.messages`, `gen_ai.output.messages` e `gen_ai.system_instructions`;
- i vecchi eventi per ruolo: `gen_ai.system.message`, `gen_ai.user.message`, `gen_ai.assistant.message`, `gen_ai.tool.message` e `gen_ai.choice`, con il messaggio in `gen_ai.event.content` quando li ha inviati l'SDK AI Inference di Azure o Semantic Kernel;
- gli attributi indicizzati: `gen_ai.prompt.N.content` e `gen_ai.completion.N.content` di OpenLLMetry, `llm.input_messages.N.message.content` e `llm.output_messages.N.message.content` di OpenInference;
- gli array di messaggi in `gen_ai.prompt`, `gen_ai.completion`, `ai.prompt.messages`, `ai.response.text`, `input.value` e `output.value`.

Quando lo span di una chiamata non contiene il prompt o la risposta, vengono letti dai record di log che portano gli id di traccia e di span della chiamata: gli stessi eventi, inviati sul segnale dei log, con il nome nell'attributo `event.name` del record o nel suo campo del nome dell'evento. Un record con l'id della traccia e senza id di span va all'unica chiamata al modello della traccia, o alla chiamata durante la quale è stato inviato, e resta fuori quando non è una sola chiamata. Ciò che registra lo span ha la precedenza, quindi una chiamata registrata in entrambi i modi mostra ogni messaggio una volta.

I messaggi del modello in `gen_ai.output.messages` che non dicono perché sono terminati sono i pezzi di una sola risposta e compaiono come una sola. Quando un client ha tagliato un prompt o una risposta, come fa Gemini CLI dopo 10.000 caratteri, la conversazione mostra i messaggi prima del taglio e dice che il resto manca.

## Risoluzione dei problemi

:::details Gli account dei provider sono collegati, ma Conversazioni e Chiamate sono vuote
Un account del provider porta ciò che ha usato e costato, giorno per giorno, mai una chiamata o una conversazione: quelle arrivano dalle tue app. La **Verifica della configurazione** su **Collega** dice se qualche app invia chiamate di IA; inviale come mostra [Invia le chiamate di IA](#invia-le-chiamate-di-ia).
:::

:::details Le chiamate arrivano, ma nessuna conversazione mostra testo
La tua strumentazione non registra il contenuto, oppure lo invia come eventi di log e i log dell'app non arrivano a OneUptime. Attivalo come mostra [Registra cosa è stato detto](#registra-cosa-è-stato-detto), e invia i log insieme alle tracce; le chiamate fatte prima restano senza testo.
:::

:::details Ogni chiamata di una chat compare come una conversazione a sé
Le chiamate non portano un id di conversazione. Imposta `gen_ai.conversation.id` o `session.id` in ogni chiamata della chat, come mostra [Raggruppa le chiamate in conversazioni](#raggruppa-le-chiamate-in-conversazioni).
:::

:::details Le chiamate mostrano token ma costano 0 $
Il modello non è nel listino integrato, oppure lo span non nomina nessun modello. Aggiungi i prezzi del modello nella scheda **Prezzi**; le chiamate che arrivano dopo hanno un prezzo. Una chiamata ad Azure OpenAI ha il prezzo del modello che l'ha servita, `gen_ai.response.model`: se il suo span non ne nomina nessuno, dai un prezzo al nome del deployment.
:::

:::details La scheda Utilizzo dice Dalle metriche di utilizzo e mostra `—` per le chiamate
I valori vengono da un servizio che invia metriche e nessuno span GenAI, come un assistente di programmazione. Una metrica porta costo e token ma nessun dettaglio per chiamata, quindi le celle delle chiamate restano vuote. Vedi [Ogni servizio è conteggiato da ciò che invia](#ogni-servizio-è-conteggiato-da-ciò-che-invia).
:::

:::details Il costo della scheda Utilizzo è inferiore alla somma dei costi in Chiamate
Alcuni span ripetono i token e il costo delle chiamate che contengono, come un'esecuzione di agente o lo span di un framework attorno allo span dell'SDK. **Chiamate** elenca ogni span con i propri valori, mentre la scheda Utilizzo, i budget e l'elenco **Conversazioni** contano ogni chiamata al modello una volta.
:::

:::details Un monitor di budget oscilla tra due stati
La finestra mobile del monitor è più corta di 15 minuti, quindi a volte non trova nessun punto. Impostala a 30 minuti.
:::

## Passaggi successivi

:::cards
- [Account dei provider di IA](/docs/telemetry/ai-provider-accounts): Utilizzo e costo dei tuoi account OpenAI, Anthropic, Azure, Bedrock, Vertex AI e Cursor, senza codice.
- [Strumenti di IA aziendali](/docs/telemetry/ai-company-tools): Cosa chiedono le tue persone a Claude Enterprise e Microsoft 365 Copilot.
- [Assistenti di programmazione IA](/docs/telemetry/ai-coding-assistants): La spesa per ingegnere di Claude Code, Cursor, Codex, Gemini CLI e Copilot.
- [Gateway IA](/docs/telemetry/ai-gateways): Traccia le chiamate ai modelli di ogni app da un unico gateway LiteLLM o Portkey.
- [Circuit breaker per agenti IA](/docs/telemetry/ai-agent-circuit-breaker): Ferma un agente fuori controllo quando scatta un avviso di budget.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Endpoint, chiavi di acquisizione e limiti per ogni segnale.
:::
