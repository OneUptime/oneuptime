# Server MCP

Il server MCP di OneUptime permette a un assistente IA di lavorare direttamente con il tuo progetto OneUptime. Collega Claude, Cursor, VS Code con GitHub Copilot o qualsiasi altro client del Model Context Protocol (MCP), e chiedigli di esaminare un incidente, interrogare log e tracce, confermare un avviso o configurare un monitor: chiama gli strumenti di OneUptime con i tuoi permessi, o con quelli di una chiave API.

:::cards
- [Collegare un client](#collegare-un-client): Dai al tuo client l'indirizzo del server ed effettua l'accesso.
- [Accedere con OneUptime](#accedere-con-oneuptime): Cosa può fare un client collegato e come scollegarlo.
- [Ottenere la tua chiave API](#ottenere-la-tua-chiave-api): Per un agente che gira senza supervisione.
- [Risoluzione dei problemi](#risoluzione-dei-problemi): Problemi di accesso, di permessi e di connessione.
:::

Questa pagina riguarda gli assistenti IA che si collegano a OneUptime. Per far usare invece a OneUptime AI gli strumenti di altri server MCP, come quelli di AWS o GitHub, vedi [Server MCP esterni](/docs/ai/external-mcp-servers).

## Come funziona

Il server MCP fa parte di ogni istanza OneUptime, su `/mcp` allo stesso indirizzo della dashboard, e usa il trasporto streamable HTTP. Non c'è nulla da installare.

- **OneUptime Cloud**: `https://oneuptime.com/mcp`
- **Self-hosted**: `https://your-oneuptime-domain.com/mcp`

```mermaid title="Come un client raggiunge il tuo progetto"
flowchart TB
    C["Il tuo<br/>client MCP:<br/>Claude,<br/>Cursor,<br/>VS Code"] -->|"HTTP a /mcp"| M["Il server MCP<br/>di OneUptime"]
    M --> W{"Come si<br/>identifica<br/>il client?"}
    W -->|"ha effettuato<br/>l'accesso"| P["Come te, nel<br/>progetto<br/>scelto"]
    W -->|"una chiave API"| K["Come la<br/>chiave,<br/>nel suo<br/>progetto"]
    W -->|"nessuno<br/>dei due"| U["Solo gli<br/>strumenti<br/>delle pagine di<br/>stato pubbliche"]
    P --> A["L'API di<br/>OneUptime,<br/>con esattamente<br/>quei permessi"]
    K --> A
```

Il server è senza stato: non emette id di sessione e ogni richiesta è indipendente, quindi funziona dietro i bilanciatori di carico e con più repliche.

## Cosa coprono gli strumenti

- **Monitor**: creare e configurare monitor, controllarne lo stato e rivederne la cronologia.
- **Risposta agli incidenti**: creare, confermare e risolvere incidenti, aggiungere note interne o pubbliche e seguirli fino alla risoluzione.
- **Avvisi**: confermare e risolvere avvisi, aggiungere note e gestire stati e gravità degli avvisi.
- **Team e reperibilità**: gestire team e criteri di reperibilità.
- **Pagine di stato**: gestire le pagine di stato e pubblicare annunci.
- **Manutenzione programmata**: creare e gestire eventi di manutenzione.
- **Telemetria**: interrogare log, metriche, tracce, eccezioni, log dei monitor, eventi di sicurezza e altro, in sola lettura.

Ci sono strumenti per creare, leggere, elencare, aggiornare, eliminare e contare per 68 tipi di record, strumenti per elencare e contare per 9 tipi di telemetria, e strumenti pensati per la risposta agli incidenti. Un tipo di record senza campi modificabili una volta creato, come il collegamento di un incidente a un avviso, non ha lo strumento di aggiornamento. Gli strumenti in sola lettura hanno `readOnlyHint` e ogni strumento che modifica qualcosa ha `destructiveHint`, così un client può eseguire da solo le chiamate in sola lettura e chiederti conferma prima di qualsiasi modifica. `openWorldHint` contrassegna gli strumenti che vanno oltre il tuo progetto: gli strumenti delle pagine di stato pubbliche; le modifiche mostrate su una pagina di stato e inviate ai suoi iscritti, come un nuovo incidente, un cambio del suo stato o una nota pubblica; gli inviti, inviati per email a persone che non fanno necessariamente già parte del tuo progetto; e gli strumenti che creano o modificano un monitor, un archivio dati o uno strumento di BI, perché poi OneUptime raggiunge l'indirizzo che gli dai. Una chiamata a uno strumento fallita torna come risultato dello strumento (`isError: true`) con uno `statusCode`, i dettagli e un suggerimento, non come errore del protocollo MCP, così l'agente può leggere l'errore e correggersi. Per impostazione predefinita, `tools/list` restituisce il profilo selezionato `core` (fino a 60 strumenti) così che i client IDE restino nei propri limiti; aggiungi `?toolsets=core,incidents,monitors,telemetry` o `?toolsets=all` per scegliere quali gruppi elencare. I campi data e colore accettano stringhe ISO-8601 semplici (`"2026-07-04T00:00:00Z"`) e colori esadecimali (`"#ff0000"`) oltre agli oggetti tipizzati.

## Prima di iniziare

- Un'istanza OneUptime: OneUptime Cloud o self-hosted.
- Un client MCP, come Claude Code, Claude, VS Code con GitHub Copilot o Cursor.
- Un account OneUptime con cui accedere, oppure una chiave API OneUptime per un agente che gira senza supervisione. Gli strumenti delle pagine di stato pubbliche non richiedono né l'uno né l'altra.
- Su OneUptime Cloud, il piano Growth o superiore: collegare un client MCP è disponibile negli stessi piani delle chiavi API.

## Collegare un client

Dai al client l'indirizzo del server e nient'altro. La prima volta che gli servono i tuoi dati, apre OneUptime nel tuo browser per farti accedere (vedi [Accedere con OneUptime](#accedere-con-oneuptime)). Su un'istanza self-hosted, usa `https://your-oneuptime-domain.com/mcp` al posto di `https://oneuptime.com/mcp`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp
```
Poi esegui `/mcp` dentro Claude Code e scegli **oneuptime** per accedere.
@tab Claude
In Claude, apri **Customize → Connectors**, scegli **Add custom connector** e inserisci `https://oneuptime.com/mcp`. Claude ti chiede di accedere a OneUptime la prima volta che gli servono i tuoi dati.
@tab VS Code
Aggiungi questo alla tua configurazione MCP (vedi [VS Code con GitHub Copilot](#vs-code-con-github-copilot) per sapere dove si trova). VS Code apre OneUptime per farti accedere quando avvii il server:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab ChatGPT
In ChatGPT, apri Impostazioni > App e connettori, scegli Crea e inserisci `https://oneuptime.com/mcp`. ChatGPT ti chiede di accedere a OneUptime la prima volta che gli servono i tuoi dati.
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp
```
Quindi esegui `codex mcp login oneuptime` per accedere.
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp"
    }
  }
}
```
:::

Qualsiasi altro client che supporta l'autorizzazione MCP funziona allo stesso modo: dagli l'indirizzo e scopre da solo tutto il resto. Vedi [Accedere (OAuth 2.1)](#accedere-oauth-21) per il protocollo.

Anche la dashboard ha questi passaggi, con l'indirizzo della tua istanza già inserito: **Impostazioni del progetto → IA → Server MCP**. E da qualsiasi risorsa (un monitor, un incidente, una pagina di stato e così via), espandi **Sviluppatori** nel suo menu laterale e scegli **Assistenti IA**: quella pagina suggerisce anche prompt che nominano la risorsa e il suo ID, così l'assistente la trova subito. Per una risorsa per cui il server MCP non ha ancora strumenti, come un gruppo di monitor, la pagina mostra come un assistente in grado di eseguire comandi può lavorarci tramite l'API REST.

## Accedere con OneUptime

Il modo più semplice per collegarsi è dare al tuo client MCP l'indirizzo del server e nient'altro. La prima volta che al client servono i tuoi dati, apre una pagina di OneUptime nel tuo browser:

:::steps
1. Accedi a OneUptime, se non l'hai già fatto.
2. Scegli il progetto in cui il client deve lavorare.
3. Scegli **Lettura e scrittura** oppure **Sola lettura**.
4. Fai clic su **Autorizza**.
:::

Il client agisce quindi come te in quel progetto. Non c'è nessuna chiave API da creare, copiare o ruotare, e nulla di segreto viene salvato in un file di configurazione.

Cosa può fare un client collegato:

- **Ha i tuoi permessi, e mai di più.** Quello che i tuoi team ti permettono di fare nel progetto è quello che può fare il client. Se il tuo ruolo cambia o lasci il progetto, vale dalla richiesta successiva del client. Lasciare il progetto scollega anche il client: la sua autorizzazione viene eliminata, e lo ricolleghi se rientri nel progetto.
- **Sola lettura significa sola lettura.** Un client autorizzato in sola lettura può usare gli strumenti `get_`, `list_` e `count_`. Gli strumenti che creano, aggiornano, eliminano, confermano o risolvono vengono rifiutati, dal server MCP e dall'API di OneUptime dietro di esso. Non puoi mai dare a un client più accesso di quanto ne abbia chiesto.
- **Vale per un solo progetto.** Per usare un secondo progetto, collega di nuovo il client e scegli quel progetto.
- **Funziona solo tramite il server MCP.** Il token di accesso del client è accettato dall'endpoint MCP e da nessun'altra parte. Non può essere usato per chiamare direttamente l'API REST di OneUptime.
- **Gli amministratori dell'istanza non ricevono un trattamento speciale.** Un client collegato da un amministratore principale ha ciò che i team di quella persona gli concedono nel progetto, non un accesso a tutta l'istanza.

### Gestire i client collegati

Ogni client collegato tramite accesso è elencato in **Impostazioni del progetto → IA → Server MCP**, sotto **Client MCP connessi**, con chi lo ha collegato, cosa può fare e quando è stato usato l'ultima volta. Vedi i client che hai collegato tu; i Proprietari del progetto e gli Amministratori del progetto vedono quelli di tutti.

Fai clic su **Disconnetti** per disconnettere un client. Smette subito di funzionare.

Un client resta collegato finché viene usato. Uno che non viene usato da 30 giorni deve accedere di nuovo.

### Controllare chi può collegare client

Per impostazione predefinita, ogni membro del progetto può collegare un client MCP. Per impedirlo ai membri di un team, apri la pagina **Autorizzazioni** del team, apri **Altre impostazioni** in fondo e aggiungi il permesso **Authorize MCP Client** in **Blocca autorizzazioni**. I client che quei membri avevano già collegato smettono subito di funzionare.

Se il progetto richiede il single sign-on, accedi al progetto con SSO nel tuo browser prima di autorizzare un client. La connessione del client dura quanto quell'accesso SSO; quando scade, o il provider SSO con cui hai effettuato l'accesso viene disattivato o eliminato, collega di nuovo il client.

Su OneUptime Cloud, collegare un client MCP è disponibile negli stessi piani delle chiavi API (Growth e superiori).

Nell'Enterprise Edition, ogni modifica fatta da un client collegato viene registrata nel log di audit a nome della persona che lo ha collegato, con il nome del client. Le modifiche fatte con una chiave API mostrano il nome della chiave.

## Ottenere la tua chiave API

Usa una chiave API per un agente che gira senza supervisione, come un job pianificato o una pipeline di CI, dove non c'è nessuno per accedere.

:::steps
### Crea la chiave

Vai in **Impostazioni del progetto → Avanzato → Chiavi API** e fai clic su **Crea: Chiave API**. Dalle un nome, come "MCP Server".

### Scegli cosa può fare

In **Accesso**, scegli **Visualizzatore** per un agente che legge soltanto, oppure **Amministratore del progetto** per uno che crea, aggiorna ed elimina anche (vedi [Permessi delle chiavi API](#permessi-delle-chiavi-api)).

### Copia la chiave

Fai clic su **Crea: Chiave API**. OneUptime mostra la chiave una sola volta, nella finestra di dialogo **Copia la tua chiave API**: copiala prima di premere **Fatto**.
:::

Le chiavi API appartengono a un progetto: il server MCP prende il progetto dalla chiave, così gli strumenti di creazione non hanno mai bisogno di un argomento `projectId`.

> [!WARNING]
> Non dare mai una chiave master a un agente IA. Una chiave API master di OneUptime è accettata anche in questa intestazione e concede accesso da amministratore a tutta l'istanza. Usa sempre una chiave API di progetto con il minimo che serve all'agente: una chiave in sola lettura basta per tutti gli strumenti `get_`, `list_` e `count_`.

## Collegarsi con una chiave API

Invia la chiave nell'intestazione `x-api-key`. A una richiesta che porta una chiave API non viene mai chiesto di accedere. Su un'istanza self-hosted, usa il tuo dominio al posto di `oneuptime.com`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Claude Desktop
Aggiungi questo a `claude_desktop_config.json`, in `~/Library/Application Support/Claude/` su macOS, `%APPDATA%\Claude\` su Windows o `~/.config/Claude/` su Linux:
```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab VS Code
La variabile di input con `"password": true` chiede la chiave all'avvio del server, invece di tenerla in chiaro:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "${input:oneuptime-api-key}"
      }
    }
  },
  "inputs": [
    {
      "type": "promptString",
      "id": "oneuptime-api-key",
      "description": "OneUptime API Key",
      "password": true
    }
  ]
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab ChatGPT
```json
{
  "url": "https://oneuptime.com/mcp",
  "headers": {
    "x-api-key": "your-api-key-here"
  }
}
```
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
:::

## VS Code con GitHub Copilot

VS Code 1.99 e versioni successive supportano in modo nativo i server MCP in GitHub Copilot Chat.

:::steps
### Verifica cosa ti serve

VS Code 1.99 o successivo, con l'estensione GitHub Copilot installata e con l'accesso effettuato, e GitHub Copilot Chat attivo.

### Apri la configurazione MCP

Premi `Ctrl+Shift+P` (`Cmd+Shift+P` su macOS), digita "MCP: Open User Configuration" e premi Invio. Si apre, o viene creato, il file `mcp.json`. Per un solo workspace, crea invece `.vscode/mcp.json` al suo interno.

### Aggiungi OneUptime

Incolla la configurazione di VS Code qui sopra: quella senza chiave, per accedere, o quella con una chiave API.

### Avvia il server

Premi `Ctrl+Shift+P` (`Cmd+Shift+P` su macOS), digita "MCP: List Servers" e scegli **oneuptime** per avviarlo. VS Code ti chiede la prima volta di fidarti del server, e poi di accedere o di inserire la tua chiave API.

### Chiedi a Copilot

Apri GitHub Copilot Chat in modalità agente e chiedi, per esempio, "Quali monitor ho in OneUptime?", "Mostrami gli incidenti recenti" o "Crea un nuovo monitor per https://example.com".
:::

## Autenticazione

Il server MCP funziona in tre modi.

### Strumenti pubblici (nessuna autenticazione richiesta)

Senza una chiave API né un accesso, un client può usare gli strumenti pubblici:

- **`oneuptime_help`**: aiuto e indicazioni sugli strumenti MCP di OneUptime
- **`oneuptime_list_resources`**: le risorse e cosa puoi fare con ciascuna
- **`oneuptime_describe_resource`**: i campi di una risorsa e come filtrare, ordinare e selezionare in base a essi
- **`search_docs`**: cerca nella documentazione integrata di OneUptime
- **`read_docs`**: leggi una pagina di documentazione completa in Markdown
- **`get_public_status_page_overview`**: la panoramica di una pagina di stato pubblica
- **`get_public_status_page_incidents`**: gli incidenti di una pagina di stato pubblica
- **`get_public_status_page_scheduled_maintenance`**: i suoi eventi di manutenzione
- **`get_public_status_page_announcements`**: i suoi annunci

Gli strumenti delle pagine di stato pubbliche accettano l'ID di una pagina di stato (un UUID) o il suo nome di dominio. Per usare solo questi, collegati con l'indirizzo e senza credenziali:

```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```

I proprietari di una pagina di stato possono disattivare l'accesso MCP per quella pagina: sulla pagina di stato, apri **Condivisione e report** nella sezione **Avanzato** del suo menu laterale, apri la scheda **MCP** e disattiva **Abilita server MCP**. L'interruttore si salva appena viene spostato. L'accesso MCP è attivo per impostazione predefinita. Finché è disattivato, i quattro strumenti `get_public_status_page_*` restituiscono un errore per quella pagina di stato; il sito della pagina di stato, il suo feed RSS e la sua API JSON pubblica non ne risentono, e gli strumenti delle pagine di stato che richiedono l'accesso (`get_status_page`, `list_status_pages` e così via) continuano a funzionare per il progetto della pagina.

### Accedere (OAuth 2.1)

Ogni altro strumento deve sapere chi sta chiamando. Un client che non invia credenziali e ne chiama uno riceve `401 Unauthorized` con un'intestazione `WWW-Authenticate` che punta ai metadati della risorsa protetta del server. È il segnale a cui un client MCP reagisce per farti accedere; `initialize`, `tools/list` e gli strumenti pubblici non lo chiedono mai.

Il server implementa la [specifica di autorizzazione MCP](https://modelcontextprotocol.io/specification/latest/basic/authorization):

- **Flusso**: authorization code OAuth 2.1 con PKCE (solo `S256`). I token di accesso vengono inviati come `Authorization: Bearer`.
- **Rilevamento**: metadati della risorsa protetta (RFC 9728) e metadati del server di autorizzazione (RFC 8414). L'emittente e la risorsa sono entrambi `https://<host>/mcp`.
- **Identità del client**: un Client ID Metadata Document (l'ID del client è un URL `https` che il server recupera), oppure la registrazione dinamica dei client (RFC 7591). Nessun client deve essere registrato da un amministratore.
- **Ambiti**: `mcp:read` per gli strumenti `get_`, `list_` e `count_`; `mcp:write` aggiunge ogni strumento che modifica qualcosa e include `mcp:read`. Un token in sola lettura che chiama uno strumento di scrittura riceve `403` con `error="insufficient_scope"`.
- **Durata dei token**: un token di accesso dura un'ora. Un refresh token dura 30 giorni e viene sostituito a ogni utilizzo; usare un refresh token già sostituito chiude la connessione.
- **Indicatori di risorsa** (RFC 8707): un token viene emesso per `https://<host>/mcp` e non è accettato da nessun'altra parte.
- **Revoca** (RFC 7009): revocare uno dei due token chiude la connessione.

### Chiave API

Un agente che gira senza supervisione invia una chiave API di OneUptime in una di queste intestazioni:

- `x-api-key`: la tua chiave API di OneUptime
- `Authorization`: un token bearer con la tua chiave API (ad es. `Bearer your-api-key-here`)

Lo schema `Bearer` non distingue tra maiuscole e minuscole. A una richiesta che porta una chiave API non viene mai chiesto di accedere.

Su OneUptime Cloud, le chiavi API funzionano solo finché il progetto è su **Growth** o superiore. Al di sotto, ogni strumento che richiede la chiave risponde `402` con un messaggio che nomina il piano, e all'agente viene detto di non riprovare. Non viene eliminato nulla: la chiave torna a funzionare così com'è appena il progetto torna su Growth, senza nulla da ricollegare. Un client collegato tramite accesso agisce come una persona e continua a funzionare ([Chiavi API e SCIM sotto il loro piano](/docs/api-reference/api-reference#chiavi-api-e-scim-sotto-il-loro-piano)).

## Endpoint disponibili

| Endpoint | Metodo | Descrizione |
| --- | --- | --- |
| `/mcp` | POST | Richieste JSON-RPC per le chiamate agli strumenti e altre operazioni |
| `/mcp` | GET | Senza un'intestazione SSE `Accept`: una breve descrizione JSON del server. Con una: `405`, perché il server senza stato non offre uno stream SSE autonomo (i client che seguono la specifica proseguono senza) |
| `/mcp` | DELETE | Non fa nulla: il server è senza stato, quindi non c'è nessuna sessione da chiudere |
| `/mcp/health` | GET | Controllo dello stato |
| `/mcp/tools` | GET | L'elenco degli strumenti, come semplice REST |

I client MCP che effettuano l'accesso usano anche gli endpoint OAuth qui sotto. Un client li trova da solo; sono elencati per chi scrive un client o configura un proxy.

| Endpoint | Metodo | Descrizione |
| --- | --- | --- |
| `/mcp/.well-known/oauth-protected-resource` | GET | Metadati della risorsa protetta (RFC 9728). Anche su `/.well-known/oauth-protected-resource/mcp` |
| `/.well-known/oauth-authorization-server/mcp` | GET | Metadati del server di autorizzazione (RFC 8414). Anche su `/mcp/.well-known/oauth-authorization-server` |
| `/mcp/oauth/authorize` | GET | Endpoint di autorizzazione: dove il client manda il tuo browser per accedere |
| `/mcp/oauth/token` | POST | Endpoint dei token: scambia un codice di autorizzazione o un refresh token |
| `/mcp/oauth/register` | POST | Registrazione dinamica dei client (RFC 7591) |
| `/mcp/oauth/revoke` | POST | Revoca dei token (RFC 7009) |

Per verificare che il server sia in esecuzione, ed elencarne gli strumenti:

```bash
curl https://oneuptime.com/mcp/health
curl https://oneuptime.com/mcp/tools
```

## Strumenti per la risposta agli incidenti

Oltre agli strumenti per ogni tipo di record, il server ha strumenti pensati per rispondere a incidenti e avvisi:

- **`acknowledge_incident`** / **`resolve_incident`**: portare un incidente allo stato Acknowledged o Resolved del progetto, come fa il pulsante della dashboard
- **`acknowledge_alert`** / **`resolve_alert`**: lo stesso per gli avvisi
- **`add_incident_note`**: aggiungere una nota a un incidente con `visibility: "internal"` (solo chi può vedere l'incidente, il predefinito) o `visibility: "public"` (pubblicata sulla pagina di stato). Markdown è supportato
- **`add_alert_note`**: aggiungere una nota interna a un avviso

Un ciclo tipico: `list_incidents` → `acknowledge_incident` → indagare con `list_logs` → `add_incident_note` (pubblica) → `resolve_incident`.

Lo strumento **`oneuptime_whoami`** restituisce il progetto a cui appartengono le tue credenziali (il suo ID e il suo nome). Per un client che ha effettuato l'accesso, dice anche con quale utente è collegato e se può apportare modifiche. È una buona prima chiamata perché un agente si orienti, e poiché gli strumenti di creazione prendono `projectId` dalle credenziali, l'agente non deve mai passare un ID di progetto.

Lo strumento **`get_setup_health`** verifica cosa è configurato male o manca nel progetto (monitor senza policy di reperibilità, metodi di notifica non verificati, sonde disconnesse, pagine di stato senza monitor) e restituisce la correzione consigliata per ogni riscontro. Non modifica nulla. Risponde a un client che ha effettuato l'accesso, come la pagina Stato della configurazione risponde a un membro del progetto, e rifiuta una chiave API.

Lo strumento **`oneuptime_call_read_tool`** esegue qualsiasi strumento di progetto in sola lettura scoperto tramite `oneuptime_list_resources` — come `list_security_events`, `get_runbook` o `get_data_table_lineage` — anche quando non è elencato direttamente nel profilo predefinito `core`. Passa `tool` e un oggetto opzionale `arguments`. Non modifica nulla e rifiuta gli strumenti di scrittura; connettiti con `?toolsets=all` o con un profilo di dominio per chiamare strumenti di scrittura fuori da `core`.

Lo strumento **`get_data_table_freshness`** dice a un agente se una tabella che Data Observability sorveglia è aggiornata prima che ne usi i dati: aggiornata o in ritardo rispetto al ritmo della tabella stessa, quando è cambiata l'ultima volta, i suoi alert aperti e com'è andata l'ultima esecuzione di ogni pipeline che la scrive. Passa `table` come `schema.table`, solo il nome della tabella o il suo ID. Non modifica nulla.

Lo strumento **`get_data_table_lineage`** dice a un agente da cosa è costruita una tabella sorvegliata e cosa viene costruito a partire da essa, prima che modifichi la tabella o si fidi dei suoi dati: le tabelle a monte e a valle in ritardo, eliminate, con alert aperti o la cui pipeline ha fallito l'ultima esecuzione, prima le più vicine, ognuna con quanti passi la separano, poi le altre, le pipeline che caricano le sue sorgenti dall'esterno e le dashboard BI costruite su di essa. Arriva a tre passi in ogni direzione, o fino a cinque con `depth`. Passa `table` come per `get_data_table_freshness`. Non modifica nulla.

Lo strumento **`oneuptime_move_in_list`** sposta una riga di un elenco ordinato, come una gravità di incidente, uno stato di incidente o uno stato di monitor, al posto di un'altra riga, come fa trascinarla nella dashboard: le righe in mezzo si spostano di un posto, e risponde con ogni riga il cui numero è cambiato. Passa `resource` (come `Incident Severity`), l'`id` della riga e `placeOfId`, l'ID della riga di cui prende il posto. Scrivere il numero di una riga con il suo strumento `update_` colloca solo quella riga, accanto a qualsiasi riga che ha già quel numero.

## Strumenti per indagare

Questi strumenti scoprono che cosa è successo nel tuo progetto, a partire dalla sua telemetria, dalla sua infrastruttura, dai suoi incidenti e avvisi, dai suoi monitor e SLO, e dalle persone che sono state avvisate. Non cambiano nulla, quindi può usarli anche una connessione in sola lettura:

- **`lookup_context`**: i servizi del progetto, i nomi delle sue metriche e gli attributi presenti nella sua telemetria, così gli altri strumenti vengono chiamati con i nomi esatti
- **`search_logs`** / **`log_histogram`**: le righe di log che corrispondono, e quante ce ne sono di ogni gravità nel tempo
- **`get_trace`** / **`query_traces`**: gli span di una traccia sotto forma di albero, e quanto durano le operazioni e quanto spesso falliscono
- **`query_metrics`**: una metrica nel tempo, come un solo numero o come una serie per ogni valore di un attributo
- **`baseline_anomaly`**: se una metrica è normale per quest'ora della settimana, a giudicare dalle sue settimane precedenti
- **`top_exceptions`**: le eccezioni aperte viste più spesso, quando ciascuna è stata vista per la prima e per l'ultima volta, e in quale punto del codice si è verificata
- **`get_profile_hotspots`** / **`compare_profiles`** / **`get_profile_function`**: dove un servizio profilato spende il suo tempo CPU o la sua memoria, che cosa ne usa di più dopo una modifica, e quanta parte ne usa una singola funzione
- **`recent_changes`**: deploy, modifiche negli account cloud collegati, nuove eccezioni, monitor andati giù o tornati attivi, e manutenzioni: tutto in un unico elenco, dal più recente
- **`get_change_details`**: una modifica di `recent_changes`, indicata dal suo `changeId`: servizio, versione, commit e ambiente; e, per un deploy il cui commit si trova in un repository che puoi leggere, collegato a OneUptime su GitHub, GitLab, Forgejo o Gitea, i commit che quel deploy ha portato con sé dopo il precedente dello stesso servizio, con le loro pull request o merge request e i file modificati
- **`query_feature_flag_impact`**: se una variante di un feature flag che la tua telemetria nomina (OpenTelemetry `feature_flag.*`) è andata peggio della baseline del flag: il tasso di errore dei suoi span, la latenza p99, le eccezioni per span e le sessioni RUM con un errore, prima le regressioni
- **`find_code_for_exception`**: per un'eccezione di `top_exceptions`, il repository collegato a OneUptime in cui si trova il suo codice e i file e le righe indicati dal suo stack trace, dicendo per ciascuno se `read_code_file` lo apre
- **`search_code`** / **`read_code_file`**: i percorsi dei file di un repository collegato a OneUptime che corrispondono a una parte del loro nome, e le righe numerate di un file, sul suo branch principale, su un altro branch o su un commit, nascondendo i valori che sembrano segreti o dati personali
- **`query_incidents`** / **`query_alerts`**: gli incidenti o gli avvisi aperti, o i più recenti, con stato, gravità e proprietari; oppure uno di essi per intero, tramite il suo ID
- **`search_incidents`** / **`search_alerts`**: incidenti o avvisi passati che parlano di ciò che è successo, qualunque siano le parole, prima i più simili
- **`get_incident_timeline`** / **`get_alert_timeline`**: che cosa è stato fatto per uno di essi, quando e da chi: i suoi cambi di stato, le sue note e il suo feed
- **`get_ai_investigation`**: che cosa ha trovato l'indagine di OneUptime AI su uno di essi: l'analisi della causa principale che ha pubblicato nella cronologia, come sono andate le sue ultime esecuzioni, o perché non ne è ancora stata eseguita nessuna
- **`query_monitors`**: i monitor con il loro stato, prima quelli che non funzionano, oppure uno di essi con i suoi proprietari e quando il suo stato è cambiato l'ultima volta
- **`query_slos`**: gli SLO con l'esito della loro ultima valutazione, oppure uno di essi con le sue regole e la sua policy del budget di errore
- **`query_on_call_policies`** / **`get_on_call_status`** / **`query_on_call_pages`**: chi viene avvisato da ogni policy di reperibilità, chi è reperibile adesso, e gli avvisi di reperibilità inviati e chi li ha riconosciuti. Ciascuno può vedere solo per sé se è stato avvisato: con l'accesso effettuato vedi quindi se hanno avvisato te, e a una chiave API `query_on_call_pages` viene rifiutato
- **`query_runbooks`**: i runbook, oppure uno di essi con ciò che fa ogni passaggio e come sono andate le sue ultime esecuzioni
- **`query_rum_applications`** / **`query_rum_web_vitals`**: le applicazioni usate dalle persone e se da ciascuna arrivano dati, e con quale rapidità si mostrano le pagine di una di esse, rispetto al periodo precedente
- **`query_ai_insights`**: i segnali precoci che OneUptime AI ha trovato nella telemetria (eccezioni nuove o in forte aumento, picchi di log di errore, tracce più lente, derive delle metriche), prima i più recenti, con l'esito del triage di ciascuno; oppure uno di essi con le sue prove
- **`list_ai_insights`**: gli stessi insight come li elenca il profilo closed-loop: anche per gravità, tipo e verdetto, con le esecuzioni dell'IA che hanno fatto il triage e la correzione di ciascuno e un link a ogni esecuzione, oppure uno di essi con le sue prove
- **`list_auto_remediation_suggestions`**: le correzioni che OneUptime AI ha proposto per gli incidenti e gli avvisi che puoi vedere, prima le più recenti: ciascuna con il suo runbook o il suo piano di comandi, perché l'IA l'ha proposta, se è stata eseguita e se la correzione ha tenuto. Per incidente, avviso, stato o verifica
- **`list_code_tasks`**: che cosa le persone e OneUptime hanno chiesto all'IA di fare nel codice dei repository che puoi leggere, prima le più recenti, come lo elenca **Codice**: lo stato di ogni richiesta, la sua ultima risposta, la sua pull request e le righe che ha modificato. In un solo repository, per stato, titolo o numero, oppure le revisioni di produzione delle pull request
- **`get_ai_outcomes`**: a che cosa ha portato il lavoro di OneUptime AI nelle ultime dodici settimane, come lo mostra **IA** > **Risultati**: le chiamate a cui ha impedito di svegliare qualcuno, le correzioni verificate in produzione, le cause principali confermate dalle persone, ciò che ha fatto per la Sicurezza dei dati e le fughe rilevate prima del merge, settimana per settimana. Con `part` e `outcome`, i record contati da uno di quei numeri
- **`query_telemetry_resources`** / **`query_resource_telemetry`**: l'infrastruttura che il progetto sorveglia (host, cluster, host Docker e Podman, virtualizzazione e storage, database, dispositivi di rete, funzioni serverless, flotte IoT e risorse cloud) e quando ogni risorsa è stata vista l'ultima volta, e le metriche, il volume di log o le operazioni di una risorsa
- **`query_containers`**: i container di un host Docker o Podman: prima quelli che hanno smesso di inviare dati, poi quelli che usano più CPU o memoria, o che si riavviano di più
- **`search_security_events`** / **`security_event_summary`**: che cosa è stato fatto, da chi e su che cosa, e quanti eventi ci sono stati di ogni classe e gravità. Le risposte di questi due strumenti nominano indirizzi e persone, che le risposte di tutti gli altri tralasciano

Uno strumento legge ciò che la chiave API o la persona che ha effettuato l'accesso può leggere nella dashboard, e nulla di più. La sua risposta tralascia i segreti e, eventi di sicurezza a parte, anche i dati personali, e contiene un link alla pagina della dashboard che mostra le stesse cose. Per vedere tutti questi strumenti nell'elenco, connettiti con `?toolsets=sre`.

Lo strumento **`confirm_or_dismiss_insight`** fa ciò che fanno i pulsanti **Conferma** e **Ignora** di un insight: `verdict: "Confirmed"` dice che valeva la pena segnalarlo, e `verdict: "Dismissed"` dice che non ne valeva la pena e chiude l'insight. Confermare un insight ignorato lo riapre. Le tue risposte dicono a OneUptime quali dei suoi risultati sono utili. Lo strumento modifica l'insight, quindi una connessione in sola lettura non può usarlo; per vederlo nell'elenco, connettiti con `?toolsets=closed-loop`.

Lo strumento **`start_code_task`** chiede all'IA di lavorare in un repository, come fa la casella delle richieste di **Codice**: `message` dice che cosa indagare o correggere, e un `incidentId`, `alertId` o `aiInsightId` le dà ciò che stai guardando. Valgono le stesse condizioni di una richiesta in **Codice**: il piano del progetto, il permesso di modificare il repository, l'IA attiva nel progetto, la connessione del repository, un provider LLM, i limiti del giorno e un Runner online. L'attività parte dal branch principale del repository, o da `baseBranch`, e apre una pull request quando modifica il codice; `list_code_tasks` mostra come procede. Lo strumento avvia un lavoro, quindi una connessione in sola lettura non può usarlo; per vederlo nell'elenco, connettiti con `?toolsets=closed-loop`.

Lo strumento **`watch_pull_request_in_production`** chiede a OneUptime di seguire una pull request che non ha aperto OneUptime, ma una persona o un altro agente, attraverso il merge e il deploy fino a un verdetto di produzione: `pullRequestUrl`, oppure `codeRepositoryId` e `pullRequestNumber`, la identifica, e `checkType` dice che cosa deve mostrare la produzione, come un'eccezione che smette di verificarsi o uno span che diventa più veloce. Lo strumento **`get_pull_request_production_verdict`** legge a che punto è una pull request seguita: non iniziata, in attesa del deploy, sotto osservazione, verificata, regredita o non verificabile, con ciò che è stato distribuito e quando. Seguire una pull request cambia ciò che OneUptime segue, quindi una connessione in sola lettura può solo leggere i verdetti.

Lo strumento **`trigger_runbook`** avvia un'esecuzione di un runbook, come fa **Esegui** nella sua pagina: `runbookId` lo identifica, un `incidentId`, `alertId` o `scheduledMaintenanceId` collega l'esecuzione a ciò che riguarda, e `inputs` dà ai suoi passaggi i loro valori. Valgono le stesse condizioni di un'esecuzione avviata nella dashboard: il permesso di eseguire i runbook, una concessione le cui etichette raggiungano il runbook, un incidente, un avviso o un evento di manutenzione che puoi leggere e, per un incidente o un avviso privato, esserne uno dei proprietari. Lo strumento avvia un lavoro, quindi una connessione in sola lettura non può usarlo; per vederlo nell'elenco, connettiti con `?toolsets=closed-loop` o `?toolsets=workflows`.

Lo strumento **`trigger_workflow`** esegue un flusso di lavoro, come fa **Esegui flusso di lavoro** nel suo Costruttore: `workflowId` lo identifica, `data` dà al suo trigger i dati con cui eseguirlo, `isDryRun` lo esegue senza i passaggi che cambiano qualcosa, e `failOnUnresolvedReferences` lo ferma su un riferimento `{{...}}` che non si risolve in nulla. A un flusso di lavoro il cui trigger agisce su un record, il record si indica con il suo numero, come `INC-8`, o con il suo ID. Valgono le stesse condizioni di un flusso di lavoro eseguito nella dashboard: il permesso di eseguire i flussi di lavoro, una concessione le cui etichette raggiungano il flusso di lavoro, e i permessi con cui il flusso di lavoro viene eseguito. Un flusso di lavoro disattivato viene eseguito solo quando lo avvia una persona, come esecuzione di prova, quindi una chiave API non può avviarlo. Lo strumento avvia un lavoro, quindi una connessione in sola lettura non può usarlo; per vederlo nell'elenco, connettiti con `?toolsets=closed-loop` o `?toolsets=workflows`.

## Strumenti per impostare

Il server ha anche le azioni di configurazione di Chiedi all'IA, una chiamata ciascuna: ciò che imposti, invece di un record alla volta. Ognuna crea i record che Chiedi all'IA e le configurazioni guidate creano per le stesse risposte, con gli stessi controlli:

- **`set_up_website_monitoring`**: un monitor di sito web o di API per un indirizzo, che apre un incidente quando l'indirizzo non risponde o risponde con un errore. È tuo, e un indirizzo che un monitor controlla già non ne riceve un secondo
- **`set_up_service_monitor`**: uno dei monitor che la configurazione guidata della telemetria consiglia per un servizio che invia telemetria: per richieste non riuscite, richieste lente, eccezioni non gestite o un picco di log di errore. Apre un avviso per il tuo team, e un monitor che il servizio ha già non ne riceve un secondo
- **`set_up_paging`**: in un progetto che non avvisa ancora nessuno, la sua prima policy di reperibilità, che avvisa te e le persone e i team che nomini per ogni nuovo incidente e ogni nuovo avviso
- **`add_to_on_call_policy`**: membri e team aggiunti a una policy di reperibilità che il progetto ha già, a uno dei suoi livelli o come nuovo livello che li avvisa quando nessuno conferma. Chi un livello avvisa già non viene aggiunto due volte. Chi è invitato e non si è ancora unito viene aggiunto con l'indirizzo a cui è stato invitato, e avvisato quando si unisce. Un indirizzo senza un invito al progetto non viene aggiunto
- **`invite_people`**: persone invitate al progetto via email. Ognuna riceve un'email di invito a tuo nome, e un indirizzo già nel progetto non viene invitato di nuovo. Vengono avvisate solo quando si uniscono, e `add_to_on_call_policy` può aggiungerle prima a una policy di reperibilità con il loro indirizzo
- **`set_how_to_reach_me`**: come ti raggiungono gli avvisi, per esempio un SMS subito e una chiamata dopo cinque minuti. Sostituisce le tue impostazioni di Come contattarmi e usa solo i metodi che hai verificato. Un numero per SMS o chiamate telefoniche che un amministratore ha aggiunto per te conta qui come verificato se il tuo server ti raggiunge lì prima che tu lo verifichi
- **`publish_status_page`**: una pagina di stato pubblica che mostra i monitor che nomini
- **`add_monitors_to_status_page`**: monitor aggiunti a una pagina di stato che il progetto ha già
- **`who_is_told`**: chi viene avvisato quando un monitor non funziona, e cosa impedirebbe di raggiungerlo. Non cambia nulla

Agiscono come te, con l'accesso tramite OAuth: una chiave API di progetto non può usare le otto che creano qualcosa. Il tuo client ti chiede conferma prima di ciascuna, e la sua risposta dice cosa è stato creato. Ciò che manca, come un permesso, un indirizzo o spazio nel piano, viene detto prima di creare qualcosa.

## Strumenti per la Sicurezza dei dati

Il server ha anche [le azioni di Sicurezza dei dati di Chiedi all'IA](/docs/data-security/integrations#chiedi-allia), una chiamata ciascuna. Ciascuna apporta esattamente la modifica che apporta il suo pulsante nella Sicurezza dei dati, a tuo nome e con i tuoi permessi, dopo gli stessi controlli:

- **`query_data_security_proposals`**: ciò che OneUptime AI propone in attesa di una persona, prima le più rischiose. Con `which: "data-types"`, i tipi di dati che ha trovato e che le scansioni non cercano ancora: nome, categoria e sensibilità di ciascuno, come è stato provato, e gli archivi e i campi in cui si trova, mai un valore. Non cambia nulla
- **`draft_data_security_rule`**: una regola di residenza, del proprietario o delle etichette scritta da una frase, come «i dati personali dell'UE devono restare nell'UE», con gli archivi che copre oggi. Non cambia nulla
- **`scrub_data_security_finding`**: **Ripulisci** su un rilevamento nella telemetria
- **`judge_data_security_finding`**: **Conferma**, o **Non sensibile** con un motivo, e lo stesso per i rilevamenti simili
- **`change_data_security_issue`**: **Riapri**, **Assegna**, **Accetta il rischio** o **Non è un problema**
- **`set_data_store_owners`**: i proprietari di un archivio, aggiunti o rimossi
- **`save_data_security_rule`**: una regola scritta da `draft_data_security_rule`
- **`respond_on_data_store`**: un'azione di risposta tramite la connessione cloud dell'archivio, come **Blocca l'accesso pubblico**
- **`fix_data_security_issue_with_ai`**: **Correggi con l'IA**, una pull request che qualcuno esamina e unisce
- **`decide_data_security_proposal`**: **Approva** o **Ignora** una proposta

Chiedi all'IA chiede a una persona prima di alcune di queste in ogni modalità, su una scheda che dice cosa cambia, cosa smette di funzionare e quanto costa: rispondere su un archivio, **Non sensibile**, **Accetta il rischio**, **Non è un problema**, cambiare i proprietari di un archivio, salvare una regola, decidere una proposta, una pulizia che qualcosa legge, e **Conferma** in un progetto che avvisa qualcuno per un problema critico. Questo server non può mostrarti quella scheda, quindi le rifiuta, dice perché e nomina la pagina di OneUptime in cui apporti la modifica. Nulla viene mai eseguito senza di essa.

Lo stesso vale per gli strumenti di creazione, aggiornamento ed eliminazione, per un client con l'accesso tramite OAuth come per una chiave API, quali che siano i suoi permessi: una scrittura che apporta una di queste modifiche viene rifiutata con le stesse parole, e la risposta nomina la stessa pagina. `update_data_security_issue` non imposta `status` su `Accepted` o `Not an issue`, `update_data_store_finding` non attiva `isSuppressed`, né `isConfirmed` dove qualcuno viene avvisato per un problema critico, e `create_residency_rule` non salva alcuna regola. Né fanno ciò per cui OneUptime AI chiede prima a una persona, qualunque cosa dicano le sue regole: un tipo di dati disattivato in `disabledDataTypeIds`, una posizione esclusa dalle scansioni di un archivio in `scanExclusions`, o un passo di un playbook di sicurezza che contiene una minaccia, o risponde su un archivio, senza l'approvazione di nessuno. E `update_label` non rinomina un'etichetta che dice produzione, come `Production` o `env: prod`, con un nome che non lo dice, né `delete_label` ne elimina una: un'etichetta del genere tiene le risorse cloud su cui si trova lontane dalle pianificazioni fuori orario e dalle regole IA che agiscono senza chiedere, e il rifiuto nomina **Impostazioni del progetto → Base → Etichette**, dove fai la modifica.

Ogni altra scrittura avviene come prima: un problema riaperto, assegnato o risolto, un rilevamento contrassegnato di nuovo come sensibile, una regola rinominata o disattivata, un tipo di dati riattivato, ogni altra etichetta rinominata o eliminata. `oneuptime_describe_resource` dice quali scritture di una risorsa vengono rifiutate, e all'agente viene detto di non riprovarne nessuna, né di farla in un altro modo.

Le altre agiscono a tuo nome, con l'accesso tramite OAuth: una chiave API di progetto non può usarle e usa solo le due che non cambiano nulla. Su un server self-hosted, `MCP_READ_ONLY=true` lascia solo gli strumenti che non cambiano nulla, e `MCP_ALLOW_DESTRUCTIVE=false` rifiuta di rimuovere i proprietari di un archivio, il che li elimina.

## Interrogare la telemetria

Log, metriche, tracce (span), eccezioni, log dei monitor e gli altri tipi di telemetria sono disponibili come strumenti `list_` e `count_` in sola lettura (`list_logs`, `list_metrics`, `list_spans`, `list_exception_instances`, `list_monitor_logs` e i loro gemelli `count_`). La telemetria arriva tramite OpenTelemetry, quindi non ci sono strumenti di creazione.

Interroga sempre la telemetria con un intervallo di tempo. Un campo di query accetta un valore o un oggetto operatore:

```json
{
  "query": {
    "time": { "_type": "GreaterThan", "value": "2026-07-04T00:00:00.000Z" }
  },
  "sort": { "time": "DESC" },
  "limit": 50
}
```

Gli operatori sono `EqualTo`, `NotEqual`, `IsNull`, `NotNull`, `EqualToOrNull`, `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual`, `InBetween`, `Search` e `Includes`. I valori di ordinamento sono `"ASC"` o `"DESC"`.

Gli strumenti `list_` e `count_` accettano qualsiasi campo, così l'elenco degli strumenti resta abbastanza piccolo perché un client lo carichi tutto in una volta. Per vedere i campi di una risorsa, cosa significa ciascuno e quali operatori accetta, un agente chiama `oneuptime_describe_resource` con la risorsa o uno dei suoi strumenti, come `Incident` o `list_incidents`.

Gli altri strumenti `list_`, di incidenti, monitor e ogni altro tipo di record, ordinano come fa l'API: un campo prende una direzione, oppure `{ "direction": "DESC", "nulls": "LAST" }` per mettere in fondo i record senza un valore in esso, e una relazione con un record ordina per un campo del record che nomina, come in `{ "incidentSeverity": { "order": "ASC" } }`. `oneuptime_describe_resource` contrassegna ciascuna di queste relazioni con `sort` e nomina i campi per cui ordina sotto `sortBy`.

## Selezione dei campi e paginazione

Gli strumenti `get_` e `list_` accettano un array `select` facoltativo di nomi di campo. Per impostazione predefinita tornano tutti i campi leggibili tranne quelli pesanti (colonne JSON, testo molto lungo e HTML), che vanno richiesti in `select`. Uno stato o una gravità torna con il suo nome accanto al suo ID: il `currentIncidentState` di un incidente come `{"_id": ..., "name": "Resolved", "isResolvedState": true}`, il suo `incidentSeverity` con il suo `name`, lo stato e la gravità di un avviso allo stesso modo, e il `currentMonitorStatus` di un monitor indicando se è operativo o offline. Così un agente può dire, con il solo `list_incidents`, quali incidenti sono ancora aperti e quanto è grave ciascuno.

Restano fuori anche i campi segreti, come il `webhookSecretKey` di un flusso di lavoro o l'`incomingRequestSecretKey` di un monitor. Uno strumento ne restituisce uno solo quando `select` lo nomina, e solo a chi può leggerlo. `oneuptime_describe_resource` li contrassegna come `secret`. Un client collegato in **Sola lettura** non riceve mai una chiave segreta che può leggere solo chi può modificare il record, come queste due: chi ne ha una può eseguire il flusso di lavoro o inviare dati al posto del monitor. Per permettere a un client di leggerne una, collegalo di nuovo e scegli **Lettura e scrittura**.

Gli strumenti di elenco paginano con `limit` (10 per impostazione predefinita, 100 al massimo) e `skip`, e ogni risposta di elenco dice esattamente cosa ha restituito:

```json
{
  "returnedCount": 10,
  "totalCount": 42,
  "skip": 0,
  "limit": 10,
  "hasMore": true,
  "data": ["..."]
}
```

## Esempi d'uso

### Domande di tutti i giorni

```text
"What's the current status of all my monitors?"
"Show me incidents from the last 24 hours"
"List the teams in this project"
"Show me our on-call policies"
```

### Monitor e incidenti

```text
"Create a new website monitor for https://example.com that checks every 5 minutes"
"Set up an API monitor for https://api.example.com/health with a 30-second timeout"
"Disable the monitor for staging.example.com while we're doing maintenance"
"Create a high-priority incident for the database outage affecting user authentication"
"Add a note to incident #123 saying 'Database connection restored, monitoring for stability'"
"Mark incident #456 as resolved"
```

### Pagine di stato

```text
"Update our status page to show 'Investigating Payment Issues' for the payment service"
"Create a status page announcement about scheduled maintenance this weekend"
```

### Interrogazioni di pagine di stato pubbliche (nessuna chiave API richiesta)

Queste funzionano senza credenziali, con i soli strumenti delle pagine di stato pubbliche:

```text
"What's the current status of status.example.com?"
"Show me recent incidents from the OneUptime status page"
"Are there any maintenance events on status.acme.com?"
"Get the latest announcements from my public status page with ID abc123-..."
```

### Più passaggi insieme

```text
"Create a scheduled maintenance window for Saturday 2-4 AM, disable all monitors for api.example.com during that time, and update the status page"
"Show me all monitors that have been down in the last hour, create incidents for any that don't already have one"
```

## Permessi delle chiavi API

| Cosa fa l'agente | Scegli in **Accesso** |
| --- | --- |
| Legge soltanto | **Visualizzatore**, oppure aggiungi permessi di lettura nella pagina della chiave |
| Crea, aggiorna ed elimina anche | **Amministratore del progetto**, oppure aggiungi il ruolo Amministratore del progetto nella pagina della chiave |

Dai a ogni chiave il minimo che le serve, ruota le chiavi regolarmente, tieni una chiave separata per ogni ambiente e controlla in OneUptime cosa fa ogni chiave.

## Configurazione self-hosted

L'accesso funziona da subito su un'istanza self-hosted. Due impostazioni lo cambiano:

| Variabile d'ambiente | Valore Helm | Cosa fa |
| --- | --- | --- |
| `DISABLE_MCP_OAUTH` | `mcpOAuth.disabled` | Impostala su `true` per disattivare l'accesso. Gli endpoint OAuth non vengono più serviti e il server MCP accetta solo chiavi API. Non viene eliminato nulla; i client collegati tornano a funzionare quando viene riattivato. |
| `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS` | `mcpOAuth.disableClientIdMetadataDocuments` | Impostala su `true` su un'istanza che non può raggiungere internet. Un client può identificarsi con un URL che OneUptime recupera; con questa impostazione, i client si registrano invece direttamente presso la tua istanza, il che non richiede nessuna richiesta in uscita. |

Se usi un tuo reverse proxy davanti a OneUptime, inoltra `/.well-known/oauth-protected-resource` e `/.well-known/oauth-authorization-server` (e tutto ciò che sta sotto) a OneUptime insieme a `/mcp`. L'ingress incluso lo fa già.

Il server costruisce ogni URL OAuth dalle impostazioni `HOST` e `HTTP_PROTOCOL`, quindi devono corrispondere all'indirizzo che le persone usano per raggiungere la tua istanza.

## Risoluzione dei problemi

### Problemi di accesso

- **Il client non mi chiede mai di accedere**: il client potrebbe non supportare l'autorizzazione MCP, oppure essere configurato con un'intestazione della chiave API, che ha la precedenza. Rimuovi l'intestazione per accedere invece.
- **Il mio progetto è disattivato nella pagina di autorizzazione**: la pagina spiega perché accanto al nome del progetto: il piano del progetto non include il collegamento di client MCP, il progetto richiede SSO e questo browser non vi ha effettuato l'accesso con SSO, oppure il tuo team non può collegare client.
- **Uno strumento viene rifiutato come "read-only"**: il client è stato autorizzato in sola lettura. Collegalo di nuovo e scegli **Lettura e scrittura**.
- **Il client ha smesso di funzionare**: è stato scollegato, non è stato usato per 30 giorni, sei stato rimosso dal progetto, oppure l'accesso SSO del progetto è scaduto o il suo provider è stato disattivato. Collegalo di nuovo.
- **Self-hosted - il client dice di non trovare il server di autorizzazione**: controlla che `HOST` e `HTTP_PROTOCOL` corrispondano al tuo indirizzo pubblico e che il tuo proxy inoltri i percorsi `/.well-known/oauth-*`.

### Errori di permessi

La chiave API, o per un client che ha effettuato l'accesso il tuo account, ha bisogno dei permessi giusti: accesso in lettura per elencare i record, in scrittura per crearli e aggiornarli, e in eliminazione per rimuoverli.

### Problemi di connessione

Controlla che l'indirizzo di OneUptime sia corretto e raggiungibile, che la chiave API sia valida e che l'endpoint di stato risponda (vedi [Endpoint disponibili](#endpoint-disponibili)).

### Chiave API non valida

- Controlla la chiave API nelle tue impostazioni di OneUptime, senza spazi o caratteri in più
- Controlla che la chiave non sia scaduta
- Su OneUptime Cloud, un `402` che dice che le chiavi API richiedono il piano Growth significa che il progetto è al di sotto: aggiorna il piano del progetto in **Impostazioni del progetto → Fatturazione e fatture → Fatturazione**, e la stessa chiave torna a funzionare

### Errori di sessione

Il server MCP è senza stato: non emette né traccia id di sessione, quindi ogni richiesta funziona su qualsiasi replica. Un client che invia un'intestazione `mcp-session-id` di una versione precedente del server può ometterla; viene ignorata. Aggiorna una vecchia configurazione del client che si aspetta che il server restituisca un id di sessione.

## Risorse disponibili

| Area | Record con strumenti per creare, leggere, elencare, aggiornare, eliminare e contare |
| --- | --- |
| Monitoraggio | Monitor, Monitor Status, Monitor Status Event |
| Incidenti | Incident, Incident State, Incident Severity, Incident State Timeline, Incident Public Note, Incident Internal Note, Incident Alert, Postmortem Action Item, Postmortem Comment, Postmortem Status, Postmortem Version |
| Avvisi | Alert, Alert State, Alert Severity, Alert State Timeline, Alert Internal Note |
| Pagine di stato | Status Page, Status Page Announcement |
| Manutenzione programmata | Maintenance Event, Scheduled Maintenance State, Scheduled Maintenance State Timeline |
| Team e reperibilità | Team, On-Call Policy, On-Call Schedule |
| Etichette | Label |
| Servizi, SLO e host | Service, Service Level Objective, Host |
| Flussi di lavoro e runbook | Workflow, Runbook |
| Sicurezza | Security Case, Security Case Evidence, Security Case Note, Security Case Priority, Security Case Status, Security Case Task, Security Detection, Security Playbook |
| Sicurezza dei dati | Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Data Security Setting, Check Setting, Compliance Setting, Custom Data Type, Residency Rule |
| Osservabilità dei dati | Data Asset, Data Check, Data Observability Setting, Data Pipeline, Data Product, Data Reconciliation, BI Tool, BI Dashboard, Warehouse Job |
| Cloud | Cloud Budget, Cloud Cost Group, Cloud Cost Line Item, Cloud Cost Report, Cloud Cost View, Required Tag |

| Area | Telemetria con soli strumenti per elencare e contare |
| --- | --- |
| Osservabilità | Log, Metric, Span, Exception Instance, Monitor Log |
| Sicurezza | Security Event, Threat Intel Indicator |
| Modifiche e costi | Change Event, Kubernetes Cost Allocation |

Gli strumenti hanno nomi in snake case: `create_incident`, `get_incident`, `list_incidents`, `update_incident`, `delete_incident` e `count_incidents`, oppure `list_logs` e `count_spans` per la telemetria. `create_incident` e `create_alert` accettano anche `ownerUsers` e `ownerTeams`: gli ID degli utenti e dei team a cui il record appartiene fin dall'inizio, che vengono avvisati della sua creazione.

## Passi successivi

:::cards
- [Chiedi all'IA](/docs/ai/ask-ai): Chiedi del tuo progetto direttamente dentro OneUptime.
- [Riferimento API di OneUptime](/docs/api-reference/api-reference): L'API REST dietro ogni strumento.
- [Permessi](/docs/permissions/index): Cosa può fare un ruolo, un team o una chiave API.
:::
