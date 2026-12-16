# Panoramica della CLI

La CLI di OneUptime, `oneuptime`, gestisce il tuo progetto OneUptime da un terminale o da uno script. Elenca, legge, crea, modifica, elimina e conta monitor, incidenti, avvisi, pagine di stato e gli altri record che l'API di OneUptime offre, con una chiave API del tuo progetto.

:::cards
- [Come funziona la CLI](#come-funziona-la-cli): Un comando, le richieste all'API che invia e la sua risposta.
- [Installare la CLI](#installare-la-cli): Lo script di installazione che il tuo OneUptime fornisce, oppure npm.
- [Eseguire i primi comandi](#eseguire-i-primi-comandi): Salva la tua chiave API, verificala, poi elenca i tuoi incidenti.
- [I comandi in sintesi](#i-comandi-in-sintesi): Ogni comando, e la pagina che lo spiega.
:::

## Come funziona la CLI

La maggior parte dei comandi invia una richiesta all'API REST di OneUptime e stampa la risposta; un'azione, come `acknowledge`, invia le poche che invia il pulsante della dashboard. La CLI prende la chiave API e l'indirizzo del tuo OneUptime da flag, variabili d'ambiente o da un contesto salvato da `oneuptime login`. La chiave decide che cosa un comando può leggere e modificare, esattamente come per l'API.

```mermaid title="Un comando, una richiesta"
flowchart TB
    T["Il tuo terminale<br/>o un job di CI"] -->|"oneuptime incident list"| C["CLI oneuptime"]
    K["La chiave API e l'URL:<br/>flag, ambiente<br/>o un contesto salvato"] --> C
    C -->|"POST /api/incident/get-list"| A["API REST di OneUptime"]
    A -->|"i record che la chiave<br/>può leggere, in JSON"| C
    C -->|"una tabella nel terminale,<br/>JSON in una pipe"| T
```

Ogni risorsa dell'API di OneUptime è un comando, 450 e più, da `incident` e `monitor` a `status-page-subscriber` e `telemetry-ingestion-key`, ciascuno con le operazioni che l'API accetta per esso. La CLI esce insieme a OneUptime, quindi la CLI della versione del tuo OneUptime ha un comando per ogni risorsa del tuo server. Esegui `oneuptime resources` per elencarle.

## Prima di iniziare

- **Node.js e npm**, in una versione LTS attuale, per installare la CLI.
- **Un computer per cui la CLI è compilata**: Linux su x64 o arm64 con glibc 2.38 o successiva (come Ubuntu 24.04, Debian 13, Fedora 39 o RHEL 10 e successive), macOS su Intel o Apple silicon, oppure Windows su x64. Alpine Linux e gli altri sistemi Linux senza glibc non sono ancora supportati.
- **Una chiave API del tuo progetto.** Creane una in **Impostazioni del progetto → Avanzato → Chiavi API** con **Crea: Chiave API**: vedi [Creare una chiave API](/docs/api-reference/api-reference#creare-una-chiave-api).
- **Su OneUptime Cloud, il piano Growth o superiore.** Le chiavi API di un progetto funzionano solo con esso: vedi [Chiavi API e SCIM sotto il loro piano](/docs/api-reference/api-reference#chiavi-api-e-scim-sotto-il-loro-piano).

## Installare la CLI

Ogni OneUptime fornisce lo script di installazione della CLI della propria versione: i comandi qui sotto lo scaricano da `https://oneuptime.com`, quindi su un OneUptime self-hosted sostituiscilo con il tuo URL. Lo script viene prima salvato come `install.sh`, così puoi leggerlo prima di eseguirlo. Chiede al tuo OneUptime la sua versione e installa la CLI della stessa versione con npm:

```bash
curl -fsSL https://oneuptime.com/install/cli -o install.sh
ONEUPTIME_URL=https://oneuptime.com bash install.sh
```

Oppure installa tu stesso il pacchetto `@oneuptime/cli` da npm. Aggiunge il comando `oneuptime`, e `--version` stampa la versione installata:

```bash
npm install -g @oneuptime/cli
oneuptime --version
```

Durante l'installazione, il pacchetto scarica la CLI compilata per il tuo computer dalla release di OneUptime su GitHub e la verifica con il checksum contenuto nel pacchetto. Dietro un proxy, passa per il proxy indicato da `HTTPS_PROXY` o dall'impostazione `https-proxy` di npm, e raggiunge direttamente gli host elencati in `NO_PROXY`. Senza accesso a GitHub, imposta `ONEUPTIME_CLI_DOWNLOAD_BASE_URL` su un mirror che contenga i file `oneuptime-cli-*` della release, oppure `ONEUPTIME_CLI_BINARY_PATH` su una CLI compilata da te.

La CLI esce insieme a OneUptime e ha lo stesso numero di versione. Su un OneUptime self-hosted, installa la CLI della versione del tuo OneUptime, così che i suoi comandi corrispondano ai record del tuo server:

```bash
npm install -g @oneuptime/cli@<your-oneuptime-version>
```

> [!WARNING]
> Le versioni della CLI precedenti alla 14.0.64 si fermano appena avviate, con un errore come `Cannot find module 'Common/Models/DatabaseModels/Index'`. Installa la 14.0.64 o una successiva con `npm install -g @oneuptime/cli@latest`. Su un OneUptime self-hosted precedente alla 14.0.64, [aggiorna prima OneUptime](/docs/installation/upgrading#come-aggiornare), poi installa la CLI della versione a cui l'hai aggiornato.

## Eseguire i primi comandi

:::steps
### Salvare la tua chiave API

Accedi con la chiave e l'indirizzo del tuo OneUptime. La CLI li salva come un contesto chiamato `default` e da ora in poi lo usa:

```bash
oneuptime login <your-api-key> https://oneuptime.com
```

Risponde `Logged in successfully. Context "default" is now active.` Su un OneUptime self-hosted, usa il suo indirizzo al posto di `https://oneuptime.com`.

### Verificare la chiave

```bash
oneuptime whoami --check
```

`login` verifica la chiave con OneUptime prima di salvarla. `--check` chiede di nuovo: mostra il progetto della chiave, la versione del tuo OneUptime e quella della CLI, e che cosa installare quando le due differiscono. Se OneUptime rifiuta la chiave, vedi [Risoluzione dei problemi](/docs/cli/authentication#risoluzione-dei-problemi).

### Elencare i tuoi incidenti

```bash
oneuptime incident list
```

I dieci incidenti più recenti compaiono come tabella.

### Vedere che cos'altro puoi gestire

```bash
oneuptime resources
```

L'elenco mostra ogni tipo di record con cui puoi lavorare, e il suo comando, come `monitor`, `status-page` o `on-call-policy`. `oneuptime monitor fields` elenca i campi di un monitor e i flag che li impostano.
:::

## I comandi in sintesi

| Comando | Che cosa fa | Per saperne di più |
| --- | --- | --- |
| `oneuptime login [api-key] [instance-url]` | Verifica e salva una chiave API e un indirizzo come contesto | [Autenticazione](/docs/cli/authentication#accedere) |
| `oneuptime context list`, `use`, `current`, `delete` | Elenca, cambia, mostra ed elimina i contesti salvati | [Autenticazione](/docs/cli/authentication#contesti) |
| `oneuptime whoami` | Mostra l'URL e la chiave API che userà il prossimo comando, e con `--check` se OneUptime accetta la chiave | [Autenticazione](/docs/cli/authentication#verificare-che-cosa-userà-la-cli) |
| `oneuptime doctor` | Controlla credenziali, raggiungibilità del server e corrispondenza della versione CLI, e con una chiave API master elenca ciò che hanno trovato i controlli del server stesso | [Riferimento dei comandi](/docs/cli/command-reference#oneuptime-doctor) |
| `oneuptime logs` | Interroga o segue i log dell'applicazione filtrati per servizio, gravità o intervallo di tempo | [Riferimento dei comandi](/docs/cli/command-reference#oneuptime-logs) |
| `oneuptime completion <shell>` | Stampa uno script di completamento shell per `bash`, `zsh`, `fish` o `powershell` | [Riferimento dei comandi](/docs/cli/command-reference#oneuptime-completion) |
| `oneuptime deploy` | Registra un deploy, o un'altra modifica, per i grafici e OneUptime AI | [Deploy e modifiche](/docs/telemetry/change-events) |
| `oneuptime data-checks apply` | Fa corrispondere i controlli dei dati del progetto a un file nel tuo repository | [Riferimento dei comandi](/docs/cli/command-reference) |
| `oneuptime dbt upload` | Invia gli artefatti di un progetto dbt dopo una build a Osservabilità dei dati | [Riferimento dei comandi](/docs/cli/command-reference#oneuptime-dbt-upload) |
| `oneuptime dsym upload <paths...>` | Invia i dSYM di un'app iOS dopo una build, così che i suoi crash e blocchi si leggano per funzione | [Configurazione mobile](/docs/rum/mobile-setup#caricare-i-dsym) |
| `oneuptime <resource> list`, `get`, `create`, `update`, `delete`, `count`, `count-by-group` | Lavora con un tipo di record | [Operazioni sulle risorse](/docs/cli/resource-operations) |
| `oneuptime <resource> fields` | Elenca i campi di una risorsa e i flag che li impostano | [Operazioni sulle risorse](/docs/cli/resource-operations#vedere-i-campi-di-una-risorsa) |
| `oneuptime <resource> acknowledge`, `resolve`, `start`, `end`, `add-note` | Fa ciò che fanno i pulsanti della dashboard su incidenti, avvisi e manutenzioni programmate | [Operazioni sulle risorse](/docs/cli/resource-operations#riconoscere-risolvere-e-aggiungere-note) |
| `oneuptime <resource> breakdown`, `export` | Dettaglia la spesa cloud di un periodo, o la esporta come file FOCUS 1.2, per `cloud-cost` | [Report ed esportazioni](/docs/telemetry/cloud-costs#report-ed-esportazioni) |
| `oneuptime resources` | Elenca i tipi di record, con i loro comandi | [Riferimento dei comandi](/docs/cli/command-reference#oneuptime-resources) |
| `oneuptime version` | Stampa la versione della CLI | [Riferimento dei comandi](/docs/cli/command-reference#oneuptime-version) |
| `oneuptime help [command]` | Mostra la guida di un comando | [Ottenere aiuto](#ottenere-aiuto) |

## Opzioni globali

Queste opzioni funzionano con ogni comando, prima o dopo di esso:

| Opzione | Che cosa fa |
| --- | --- |
| `--api-key <key>` | La chiave API per questo comando, al posto di quella salvata |
| `--url <url>` | L'indirizzo del tuo OneUptime per questo comando |
| `--context <name>` | Un contesto salvato per questo comando, al posto di quello attuale |
| `-o, --output <format>` | `table`, `json` o `wide`, `yaml`: vedi [Formati di output](/docs/cli/output-formats) |
| `--json` | Lo stesso di `-o json` |
| `-q, --quiet` | Stampa solo gli ID delle risorse, uno per riga |
| `--no-color` | Stampa senza colori |
| `-V, --version` | Stampa la versione della CLI |
| `-h, --help` | Mostra la guida del comando |

## Ottenere aiuto

Ogni comando ha la sua guida, con i suoi argomenti, le sue opzioni e i suoi valori predefiniti:

```bash
oneuptime --help
oneuptime help incident
oneuptime incident list --help
```

## Passi successivi

:::cards
- [Autenticazione](/docs/cli/authentication): Contesti per ogni ambiente, e quale chiave usa un comando.
- [Operazioni sulle risorse](/docs/cli/resource-operations): Elencare, leggere, creare, modificare, eliminare e contare record.
- [Formati di output](/docs/cli/output-formats): Tabelle per le persone, JSON per gli script.
- [Scripting e CI/CD](/docs/cli/scripting): Codici di uscita, jq e pipeline.
- [CLI per agenti IA](/docs/cli/ai-agents): Quando un agente esegue la CLI e quando usa il server MCP.
- [Riferimento dei comandi](/docs/cli/command-reference): Ogni comando, opzione e valore predefinito.
:::
