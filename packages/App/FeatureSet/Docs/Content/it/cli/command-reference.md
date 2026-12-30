# Riferimento dei comandi

Ogni comando della CLI `oneuptime`, con i suoi argomenti, le sue opzioni e i suoi valori predefiniti. Aggiungi `--help` a qualsiasi comando per vedere la stessa cosa nel tuo terminale.

:::cards
- [Opzioni globali](#opzioni-globali): Le opzioni che ogni comando accetta.
- [Accesso e contesti](#accesso-e-contesti): login e i comandi context.
- [Comandi delle risorse](#comandi-delle-risorse): Le operazioni, i campi e le azioni di ogni risorsa.
- [Altri comandi](#altri-comandi): deploy, dbt upload, dsym upload, data-checks apply, whoami, resources, version e help.
:::

## I comandi

```mermaid title="I comandi della CLI oneuptime"
flowchart LR
    O["oneuptime"] --> L["login"]
    O --> C["context"]
    C --> C1["list<br/>use<br/>current<br/>delete"]
    O --> R["incident, monitor<br/>e ogni risorsa"]
    R --> R1["list<br/>get<br/>create<br/>update<br/>delete<br/>count<br/>count-by-group<br/>fields"]
    R --> R2["acknowledge<br/>resolve<br/>start<br/>end<br/>add-note"]
    O --> D["dbt"]
    D --> D1["upload"]
    O --> S["dsym"]
    S --> S1["upload"]
    O --> U["deploy<br/>whoami<br/>resources<br/>version<br/>help"]
```

## Opzioni globali

| Opzione | Che cosa fa | Predefinito |
| --- | --- | --- |
| `--api-key <key>` | La chiave API per questo comando | `ONEUPTIME_API_KEY`, poi la chiave del contesto |
| `--url <url>` | L'indirizzo del tuo OneUptime per questo comando | `ONEUPTIME_URL`, poi l'URL del contesto |
| `--context <name>` | Il contesto salvato da usare per questo comando | Il contesto attuale |
| `-o, --output <format>` | `json`, `table`, `wide` o `yaml` | `table` in un terminale, `json` in una pipe |
| `--json` | Lo stesso di `-o json` | |
| `-q, --quiet` | Stampa solo gli ID delle risorse, uno per riga | |
| `--no-color` | Stampa senza colori | Colori, a meno che `NO_COLOR` non sia impostata |
| `-V, --version` | Stampa la versione della CLI | |
| `-h, --help` | Mostra la guida di un comando | |

Le opzioni vanno prima o dopo il comando: `oneuptime --context staging incident list` e `oneuptime incident list --context staging` fanno la stessa cosa.

Ogni comando accetta `-o` e `--json`, quindi le tabelle qui sotto li tralasciano. Un comando la cui risposta è una frase, come `delete`, stampa la frase a meno che `-o json` o `--json` non chieda JSON: vedi [Formati di output](/docs/cli/output-formats#json).

## Accesso e contesti

### `oneuptime login`

Verifica e salva una chiave API e un indirizzo come contesto, rendendolo quello corrente. Vedi [Accedere](/docs/cli/authentication#accedere).

```bash
oneuptime login [api-key] [instance-url] [--context-name <name>] [--api-key-stdin] [--skip-verify]
```

| Argomento o opzione | Obbligatorio | Che cos'è | Predefinito |
| --- | --- | --- | --- |
| `[api-key]` | No | Una chiave API del tuo progetto (richiesta se omessa) | |
| `[instance-url]` | No | L'indirizzo del tuo OneUptime, come `https://oneuptime.com` | |
| `--context-name <name>` | No | Il nome con cui salvare il contesto | `default` |
| `--api-key-stdin` | No | Legge la chiave API dallo standard input | |
| `--skip-verify` | No | Salva le credenziali senza convalidarle rispetto a OneUptime | |

### `oneuptime context list`

Elenca i contesti salvati; `*` segna quello attuale. Le chiavi API non vengono mai elencate: il JSON dà per ogni contesto `name`, `apiUrl` e `isCurrent`.

```bash
oneuptime context list
```

### `oneuptime context use`

Rende attuale un contesto salvato.

```bash
oneuptime context use <name>
```

| Argomento | Obbligatorio | Che cos'è |
| --- | --- | --- |
| `<name>` | Sì | Il nome di un contesto salvato |

### `oneuptime context current`

Mostra il nome e l'URL del contesto attuale, e la sua chiave API nascosta tranne i primi quattro e gli ultimi quattro caratteri.

```bash
oneuptime context current
```

### `oneuptime context delete`

Elimina un contesto salvato. Se era quello attuale, diventa attuale il primo contesto rimasto.

```bash
oneuptime context delete <name>
```

| Argomento | Obbligatorio | Che cos'è |
| --- | --- | --- |
| `<name>` | Sì | Il nome di un contesto salvato |

## Comandi delle risorse

`<resource>` è il comando di un tipo di record, preso dalla tabella [Risorse](#risorse), come `incident` o `monitor`. Una risorsa ha le operazioni che l'API accetta per essa, la maggior parte tutte e sette, e `oneuptime <resource> --help` elenca le sue. Vedi [Operazioni sulle risorse](/docs/cli/resource-operations) per degli esempi.

### `oneuptime <resource> list`

Elenca i record, i più recenti prima. Le etichette sono invece elencate per nome, prima quelle numerate (`2. Team` prima di `10. Owner`). I record che ordini trascinandoli, come gli stati degli incidenti, sono elencati in quell'ordine.

```bash
oneuptime <resource> list [--query <json>] [--limit <n>] [--skip <n>] [--sort <json>] [--fields <names>] [--all]
```

| Opzione | Che cosa fa | Predefinito |
| --- | --- | --- |
| `--query <json>` | Un filtro, in JSON | Ogni record che la chiave può leggere |
| `--limit <n>` | Il numero massimo di record da restituire, fino a 10.000 | `10` |
| `--skip <n>` | Quanti record saltare prima | `0` |
| `--sort <json>` | L'ordine, in JSON: `{"<field>":"ASC"}` o `{"<field>":"DESC"}` | I più recenti prima |
| `--fields <names>` | I campi da restituire, separati da virgole; un campo di un record collegato dopo un punto, come in `currentIncidentState.name` | Ogni campo che la chiave può leggere |
| `--all` | Ogni record che corrisponde, 100 alla volta, fino a 100.000, al posto di `--limit` e `--skip`. Solo record: la telemetria non ha `--all` | |

### `oneuptime <resource> get`

Legge un record.

```bash
oneuptime <resource> get <id> [--fields <names>]
```

| Argomento o opzione | Obbligatorio | Che cos'è |
| --- | --- | --- |
| `<id>` | Sì | L'ID del record, un UUID |
| `--fields <names>` | No | I campi da restituire, separati da virgole. Predefinito: ogni campo che la chiave può leggere |

### `oneuptime <resource> create`

Crea un record e lo stampa.

```bash
oneuptime <resource> create [--<field> <value>]... [--data <json>] [--file <path>]
```

| Opzione | Obbligatorio | Che cos'è |
| --- | --- | --- |
| `--<field> <value>` | I campi che una creazione deve indicare | Il valore di un campo: `--title <text>`, `--incident-severity-id <id>`, `--labels <ids>`. `oneuptime <resource> create --help` li elenca. Solo record |
| `--data <json>` | No | Il record, come JSON |
| `--file <path>` | No | Un file JSON che contiene il record. Indicato insieme a `--data`, viene usato il file |

I flag si aggiungono sopra `--data` o `--file`. Un campo che nomina una persona per ID utente ha anche un flag che la nomina per indirizzo email: `--user-email` accanto a `--user-id`.

### `oneuptime <resource> update`

Modifica i campi che indichi.

```bash
oneuptime <resource> update <id> [--<field> <value>]... [--data <json>] [--file <path>]
```

| Argomento o opzione | Obbligatorio | Che cos'è |
| --- | --- | --- |
| `<id>` | Sì | L'ID del record |
| `--<field> <value>` | No | Un campo da modificare: `oneuptime <resource> update --help` li elenca. Solo record |
| `--data <json>` | No | I campi da modificare, come JSON |
| `--file <path>` | No | Un file JSON che contiene i campi da modificare. Indicato insieme a `--data`, viene usato il file |

### `oneuptime <resource> delete`

Elimina un record. Chiede conferma in un terminale e richiede `--force` o `-y` in modalità non interattiva.

```bash
oneuptime <resource> delete <id> [--force] [-y, --yes] [--workflows-run-as <value>] [--workflows-run-as-custom-role-id <id>]
```

| Argomento o opzione | Obbligatorio | Che cos'è |
| --- | --- | --- |
| `<id>` | Sì | L'ID del record |
| `--force` | No | Salta la conferma (obbligatorio in modalità non interattiva) |
| `-y, --yes` | No | Salta la conferma (alias di `--force`) |
| `--workflows-run-as <value>` | No | Solo ruoli personalizzati: con cosa vengono eseguiti, una volta eliminato il ruolo, i flussi di lavoro eseguiti con esso, `Default` o `CustomRole`. Un ruolo con cui vengono eseguiti flussi di lavoro si elimina solo con questo flag |
| `--workflows-run-as-custom-role-id <id>` | No | Solo ruoli personalizzati: con `--workflows-run-as CustomRole`, l'altro ruolo personalizzato con cui vengono eseguiti |

### `oneuptime <resource> count`

Conta i record e stampa il numero.

```bash
oneuptime <resource> count [--query <json>]
```

| Opzione | Obbligatorio | Che cos'è |
| --- | --- | --- |
| `--query <json>` | No | Un filtro, in JSON. Senza filtro, ogni record che la chiave può leggere |

### `oneuptime <resource> count-by-group`

Conta i record in base ai valori di uno a tre campi e stampa una riga per ogni valore con il suo conteggio, i più grandi prima, fino a 1.000 righe.

```bash
oneuptime <resource> count-by-group --group-by <fields> [--query <json>]
```

| Opzione | Obbligatorio | Che cos'è |
| --- | --- | --- |
| `--group-by <fields>` | Sì | Da uno a tre campi, separati da virgole, come `currentIncidentStateId`. `oneuptime <resource> count-by-group --help` elenca i campi per cui una risorsa si raggruppa |
| `--query <json>` | No | Un filtro, in JSON. Senza filtro, ogni record che la chiave può leggere |

### `oneuptime <resource> fields`

Elenca i campi della risorsa: a che cosa serve ciascuno, il suo tipo, se una creazione deve indicarlo e il flag che lo imposta. Li legge dalla CLI stessa, senza chiave API e senza richieste.

```bash
oneuptime <resource> fields
```

### `oneuptime <resource> acknowledge`

Sposta un incidente, un avviso o un episodio dell'uno o dell'altro nello stato riconosciuto del tuo progetto, come fa il pulsante della dashboard. Un record già riconosciuto, o oltre, resta com'è.

```bash
oneuptime <resource> acknowledge <id>
```

| Argomento | Obbligatorio | Che cos'è |
| --- | --- | --- |
| `<id>` | Sì | L'ID del record |

### `oneuptime <resource> resolve`

Sposta un incidente, un avviso o un episodio dell'uno o dell'altro nello stato risolto del tuo progetto.

```bash
oneuptime <resource> resolve <id>
```

| Argomento | Obbligatorio | Che cos'è |
| --- | --- | --- |
| `<id>` | Sì | L'ID del record |

### `oneuptime <resource> start`

Sposta un evento di manutenzione nello stato in corso del tuo progetto.

```bash
oneuptime <resource> start <id>
```

| Argomento | Obbligatorio | Che cos'è |
| --- | --- | --- |
| `<id>` | Sì | L'ID dell'evento |

### `oneuptime <resource> end`

Sposta un evento di manutenzione nello stato terminato del tuo progetto.

```bash
oneuptime <resource> end <id>
```

| Argomento | Obbligatorio | Che cos'è |
| --- | --- | --- |
| `<id>` | Sì | L'ID dell'evento |

### `oneuptime <resource> add-note`

Aggiunge una nota a un incidente, un avviso, un episodio dell'uno o dell'altro o un evento di manutenzione.

```bash
oneuptime <resource> add-note <id> --note <markdown> [--public]
```

| Argomento o opzione | Obbligatorio | Che cos'è |
| --- | --- | --- |
| `<id>` | Sì | L'ID del record |
| `--note <markdown>` | Sì | La nota, in Markdown |
| `--public` | No | La pubblica sulle pagine di stato del record, dove i suoi iscritti vengono avvisati. Solo incidenti, i loro episodi e manutenzioni programmate |

### `oneuptime <resource> breakdown`

Solo `cloud-cost`. Quanto sono costati i cloud in un periodo, dettagliato come lo dettaglia **Cloud → Spesa → Costi**, con il periodo precedente accanto a ogni riga: per servizio, regione, account, risorsa, ambiente App Platforms, app, valore di un tag o gruppi di una vista dei costi. Legge come la chiave può leggere i costi. Vedi [Report ed esportazioni](/docs/telemetry/cloud-costs#report-ed-esportazioni).

```bash
oneuptime <resource> breakdown [--by <dimension>] [--tag-key <key>] [--view <id>] [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--currency <code>] [--basis <basis>] [--no-compare] [--csv]
```

| Opzione | Obbligatorio | Che cos'è | Predefinito |
| --- | --- | --- | --- |
| `--by <dimension>` | No | Per cosa dettagliare la spesa: `service`, `region`, `account`, `resource`, `environment`, `app`, `tag` o `group` | `service` |
| `--tag-key <key>` | Con `--by tag` | Il tag per i cui valori si dettaglia la spesa, ad esempio `team` | |
| `--view <id>` | Con `--by group` | La vista dei costi per i cui gruppi si dettaglia la spesa | |
| `--period <period>` | No | I giorni da leggere: `this-month`, `last-month`, `last-week` o `last-30-days`, secondo il calendario UTC | `this-month` |
| `--start-date <date>` | No | Il primo giorno, ad esempio `2026-11-01`, al posto di `--period` | |
| `--end-date <date>` | No | L'ultimo giorno, ad esempio `2026-11-30`, con `--start-date` | |
| `--account <id...>` | No | Solo i costi di questo account cloud; ripetilo per più account | Tutti gli account |
| `--currency <code>` | No | La valuta, ad esempio `USD` | Quella della maggior parte dei tuoi account |
| `--basis <basis>` | No | La base di costo: `billed`, `amortized` o `net` | Quella del progetto |
| `--no-compare` | No | Esclude il periodo precedente | |
| `--csv` | No | Stampa il CSV che dà **Scarica CSV** nella pagina Costi | |

### `oneuptime <resource> export`

Solo `cloud-cost`. Ogni costo di un periodo come file FOCUS 1.2, per gli strumenti finanziari che leggono FOCUS. Al massimo 93 giorni alla volta. Vedi [FOCUS](/docs/telemetry/cloud-costs#focus).

```bash
oneuptime <resource> export [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--file <path>]
```

| Opzione | Obbligatorio | Che cos'è | Predefinito |
| --- | --- | --- | --- |
| `--period <period>` | No | I giorni da esportare: `this-month`, `last-month`, `last-week` o `last-30-days` | `last-month` |
| `--start-date <date>` | No | Il primo giorno, ad esempio `2026-10-01`, al posto di `--period` | |
| `--end-date <date>` | No | L'ultimo giorno, ad esempio `2026-12-31`, con `--start-date` | |
| `--account <id...>` | No | Solo i costi di questo account cloud; ripetilo per più account | Tutti gli account |
| `--file <path>` | No | Scrive il file qui | L'output standard |

### Risorse

Ogni risorsa dell'API di OneUptime è un comando, con le operazioni che l'API accetta per essa, `fields` e le azioni dei record che ne hanno:

{{CLI_RESOURCE_COMMANDS}}

La CLI esce insieme a OneUptime, quindi `oneuptime resources` elenca i comandi della versione che hai installato.

### Richieste all'API

Ogni operazione è una richiesta all'API, con la chiave nell'intestazione `APIKey`. `<path>` è il percorso API della risorsa, dato da `oneuptime resources`: `/incident` per `incident`, `/on-call-duty-policy` per `on-call-policy`.

| Operazione | Richiesta | Corpo |
| --- | --- | --- |
| `list` | `POST /api/<path>/get-list` | `query`, `select`, `skip`, `limit` e `sort` |
| `get` | `POST /api/<path>/<id>/get-item` | `select` |
| `create` | `POST /api/<path>` | `{"data": ...}` |
| `update` | `PUT /api/<path>/<id>/` | `{"data": ...}` |
| `delete` | `DELETE /api/<path>/<id>/` | Nessuno, oppure `miscDataProps` con `--workflows-run-as` |
| `count` | `POST /api/<path>/count` | `query` |
| `count-by-group` | `POST /api/<path>/count-by-group` | `query` e `groupBy` |

Un'azione legge gli stati del tuo progetto e il record, poi crea una riga nella cronologia degli stati del record, come fa il pulsante della dashboard: `acknowledge` su un incidente crea un `incident-state-timeline`. `add-note` crea un `incident-internal-note`, oppure con `--public` un `incident-public-note`. Un flag di email elenca prima i membri del team del progetto con quell'indirizzo. Quando OneUptime rifiuta un campo che la chiave non può leggere, un elenco o una lettura chiede di nuovo senza di esso.

## Altri comandi

### `oneuptime deploy`

Registra da una pipeline un deploy o un'altra modifica, che compare sui grafici del servizio e che OneUptime AI legge quando indaga su un incidente. Scrive con una chiave di acquisizione della telemetria, non con una chiave API. Vedi [Deploy e modifiche](/docs/telemetry/change-events).

```bash
oneuptime deploy [--service <name>] [--service-version <version>] [--previous-version <version>] [--commit <sha>] [--repository <url>] [--branch <name>] [--pull-request <number>] [--environment <name>] [--title <title>] [--description <text>] [--type <type>] [--time <time>] [--attribute <key=value...>] [--ingestion-key <key>]
```

| Opzione | Obbligatorio | Che cos'è | Predefinito |
| --- | --- | --- | --- |
| `--service <name>` | No | Il servizio rilasciato | Una modifica che riguarda tutto il progetto |
| `--service-version <version>` | No | La versione rilasciata | |
| `--previous-version <version>` | No | La versione che ha sostituito | |
| `--commit <sha>` | No | Il commit rilasciato | |
| `--repository <url>` | No | Il repository in cui si trova il commit | |
| `--branch <name>` | No | Il branch rilasciato | |
| `--pull-request <number>` | No | La pull request rilasciata | |
| `--environment <name>` | No | L'ambiente in cui è stato rilasciato | |
| `--title <title>` | No | Il titolo della modifica; un tipo diverso da un deploy ne richiede uno | `Deploy <version>` |
| `--description <text>` | No | I dettagli della modifica | |
| `--type <type>` | No | Il tipo di modifica, come `config-change` o `rollback` | `deployment` |
| `--time <time>` | No | Quando è avvenuta, come `2026-10-19T10:00:00Z` | Adesso |
| `--attribute <key=value...>` | No | Altri attributi, come `key=value`, uno o più | |
| `--ingestion-key <key>` | No | Una chiave di acquisizione della telemetria del progetto | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dbt upload`

Invia gli artefatti di un progetto dbt dopo una build, dalla CI o da un job di dbt Cloud, a Osservabilità dei dati. I suoi modelli compaiono sulle tabelle che costruiscono, con la loro derivazione, i suoi test compaiono accanto ai controlli di OneUptime e possono generare avvisi, e ogni build è un'esecuzione della pipeline del progetto. Legge `manifest.json` e `run_results.json` dalla cartella di destinazione di dbt, invia solo ciò che Osservabilità dei dati ne legge e scrive con una chiave di acquisizione della telemetria, non con una chiave API. La pagina Documentazione di Osservabilità dei dati, nella tua dashboard, lo mostra in un job di CI.

```bash
oneuptime dbt upload [--target-path <dir>] [--manifest <file>] [--run-results <file>] [--project <name>] [--ingestion-key <key>]
```

| Opzione | Obbligatorio | Che cos'è | Predefinito |
| --- | --- | --- | --- |
| `--target-path <dir>` | No | La cartella in cui dbt ha scritto i suoi artefatti | `target` |
| `--manifest <file>` | No | Il manifest da inviare | `manifest.json` nella cartella di destinazione |
| `--run-results <file>` | No | I risultati dell'esecuzione da inviare | `run_results.json` nella cartella di destinazione |
| `--project <name>` | No | Il nome del progetto dbt, necessario solo quando non si invia un manifest | Il progetto del manifest |
| `--ingestion-key <key>` | No | Una chiave di acquisizione della telemetria del progetto | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dsym upload`

Invia i dSYM di un'app iOS dopo una build, dalla CI o da una fase di build di Xcode, così che in **Eccezioni** i frame dei suoi crash e blocchi prendano il nome dalle loro funzioni e vengano raggruppati in base a esse da una release all'altra. Legge ogni dSYM sulla tua macchina: un bundle `.dSYM`, una cartella che li contiene come la cartella `dSYMs` di un archivio, uno zip che li contiene come li fornisce App Store Connect, o il file DWARF di un dSYM. Invia solo l'UUID, l'architettura e i nomi delle funzioni di ogni binario, e scrive con una chiave di acquisizione della telemetria, non con una chiave API. Un binario privato delle sue funzioni viene escluso con un avviso. Quando OneUptime è occupato e chiede di attendere, attende quanto richiesto, al massimo un minuto, e li invia di nuovo; dopo il quinto tentativo, termina con un errore. Vedi [Caricare i dSYM](/docs/rum/mobile-setup#caricare-i-dsym).

```bash
oneuptime dsym upload <paths...> [--app <name>] [--ingestion-key <key>]
```

| Opzione | Obbligatorio | Che cos'è | Predefinito |
| --- | --- | --- | --- |
| `--app <name>` | No | L'app a cui appartengono, indicata con il suo `service.name`, conservato accanto a essi | |
| `--ingestion-key <key>` | No | Una chiave di acquisizione della telemetria del progetto | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime data-checks apply`

Fa corrispondere i controlli dei dati del progetto a un file YAML, così sono conservati in un repository e rivisti come codice. Un errore in qualsiasi punto del file non applica nulla e termina con un errore. Il formato del file è in [Controlli e riconciliazioni](/docs/data-observability/checks).

```bash
oneuptime data-checks apply <file> [--dry-run] [--prune]
```

| Opzione | Obbligatorio | Che cos'è | Predefinito |
| --- | --- | --- | --- |
| `--dry-run` | No | Dice cosa cambierebbe, e non cambia nulla | Disattivato |
| `--prune` | No | Elimina i controlli creati da un'applicazione precedente che il file non nomina più | Disattivato |

### `oneuptime whoami`

Mostra l'URL e la chiave API che userà il prossimo comando, con la chiave mascherata, e il contesto da cui vengono. Senza `--check`, non chiama OneUptime. Vedi [Verificare che cosa userà la CLI](/docs/cli/authentication#verificare-che-cosa-userà-la-cli).

```bash
oneuptime whoami [--check]
```

| Opzione | Obbligatorio | Che cos'è |
| --- | --- | --- |
| `--check` | No | Chiede a OneUptime se accetta la chiave, e mostra il progetto della chiave, la versione del tuo OneUptime e quella della CLI |

### `oneuptime resources`

Elenca ogni tipo di record per cui la CLI ha un comando: il suo comando, i nomi al singolare e al plurale, il tipo e il percorso API, e il totale. Il JSON dà per ciascuno `name`, `singularName`, `pluralName`, `modelType`, `apiPath`, `operations` e `actions`.

```bash
oneuptime resources [--type <type>] [--search <term>]
```

| Opzione | Obbligatorio | Che cos'è | Predefinito |
| --- | --- | --- | --- |
| `--type <type>` | No | `database` per i record, `analytics` per la telemetria | Entrambi |
| `--search <term>` | No | Filtra le risorse per nome comando, nome singolare o plurale, oppure percorso API | |

### `oneuptime doctor`

Controlla credenziali CLI, raggiungibilità del server, allineamento tra versione CLI e server, autenticazione e, con una chiave API master, ciò che hanno trovato i controlli del server stesso: le rilevazioni che Integrità di OneUptime elenca nell'Admin Dashboard, da `/api/admin/health/doctor`.

```bash
oneuptime doctor [--json]
oneuptime doctor --compose [folder] [--logs] [--since <duration>] [--reference <reference>] [--all] [--fix] [--yes] [--bundle]
oneuptime doctor --kubernetes [-n <namespace>] [-r <release>] [--kube-context <context>] [--logs] [--since <duration>] [--component <component>] [--all]
```

Il controllo `server-health` fallisce quando il server elenca una rilevazione da correggere, come PostgreSQL che non risponde, e il comando esce allora con il codice 1. Avvisa quando una rilevazione merita solo un'occhiata, o quando uno dei controlli del server non è stato eseguito, e passa solo quando il server non ha trovato nulla che non va. Ogni rilevazione viene stampata sotto il controllo con la sua correzione. Con qualsiasi altra chiave API il controllo viene saltato.

Con `--json`, il controllo `server-health` ha un elenco `findings`, ciascuna con l'`id` stabile del server (come `postgres` o `setup-email`), `level` (`fix` o `warn`), `title`, `sentence`, `fix` e `link` (la pagina dell'Admin Dashboard o la guida in cui si corregge), e un elenco `unchecked` dei controlli che non è stato possibile eseguire, ciascuno con `check`, `title` e `sentence`.

Con `--compose` o `--kubernetes`, controlla un'installazione in sé, senza chiave API. `--compose` esegue i controlli di `npm run doctor` nella cartella in cui OneUptime è stato installato con Docker Compose, quella indicata o quella corrente: i controlli propri di quella cartella, quindi sempre quelli della release installata lì. Li esegue con il `node` presente nel tuo `PATH`, come fa `npm run doctor`. `--kubernetes` controlla la release Helm raggiunta da `kubectl`, su qualsiasi computer con `kubectl`, Windows compreso, senza bash, jq né curl: ogni pod e perché uno non si avvia o continua a riavviarsi, i nodi su cui girano, il Job di migrazione di un aggiornamento, i PersistentVolumeClaim, l'autoscaling, ciò che il chart ha trovato nei tuoi valori, che cosa OneUptime dice che non va in lui, chiesto all'interno del pod dell'app, e se l'indirizzo che le persone aprono raggiunge questo OneUptime dal tuo computer con un certificato di cui si fida. Lì `--context` indica il contesto kubectl, come fa `--kube-context`. `diagnose.sh` controlla comunque i database dall'interno dei loro pod, l'uso delle risorse e l'ingress, e scrive il pacchetto di supporto.

Entrambi stampano ciò che hanno trovato dal più grave, ogni rilevazione con la sua soluzione, sotto gli id che le danno `npm run doctor` e `diagnose.sh`, e ciò che OneUptime dice che non va in lui con le stesse parole. Con `--json` entrambi stampano l'esecuzione come un unico documento JSON di una sola forma, quella descritta da `Scripts/Install/DoctorReport.schema.json`, il cui `tool` è `npm-run-doctor` per `--compose` e `oneuptime-doctor` per `--kubernetes`. Con `-q` non stampano nulla quando va tutto bene, e altrimenti solo ciò che richiede attenzione. Entrambi escono con `0` quando non c'è nulla da correggere e con `1` quando qualcosa va corretto. `--compose` esce con `2` solo quando il doctor stesso non è riuscito a partire o ad arrivare in fondo, come fa `npm run doctor`: un'opzione che non accetta, una cartella in cui non è installato alcun OneUptime, un pacchetto di supporto che non è riuscito a scrivere o un suo errore. Un controllo di OneUptime stesso che non è stato possibile eseguire vi compare nell'elenco e non cambia il codice. `--kubernetes` esce con `2` quando non c'è nulla da correggere ma non è stato possibile eseguire un controllo, o nessuno, come fa `diagnose.sh`: ha ricevuto un'opzione che non accetta, non c'è `kubectl`, il cluster non è raggiungibile, non riesce a capire in quale namespace gira OneUptime, Kubernetes non ha concesso un permesso di cui un controllo ha bisogno, `kubectl` non è riuscito a leggere ciò di cui un controllo ha bisogno, `--component` nomina un componente che OneUptime non esegue, o non è stato possibile eseguire uno dei controlli di OneUptime stesso.

| Opzione | Obbligatorio | Che cos'è | Predefinito |
| --- | --- | --- | --- |
| `--compose [folder]` | No | Controlla OneUptime installato con Docker Compose in questa cartella, con i controlli di `npm run doctor` | La cartella corrente |
| `--kubernetes` | No | Controlla la release Helm di OneUptime raggiunta da `kubectl` | |
| `-n, --namespace <namespace>` | No | Con `--kubernetes`: il namespace in cui gira OneUptime | Il namespace dei pod con l'etichetta `appname=oneuptime` |
| `-r, --release <release>` | No | Con `--kubernetes`: la release Helm | Letta dalle etichette del pod dell'app |
| `--kube-context <context>` | No | Con `--kubernetes`: il contesto kubectl da usare | Il contesto corrente |
| `--component <component>` | No | Con `--kubernetes`: legge i log solo di questo componente, come `app` o `nginx` | Ogni componente |
| `--all` | No | Elenca anche i controlli superati | |
| `--logs` | No | Mostra gli errori registrati da ogni componente | |
| `--since <duration>` | No | Con `--logs`: quanto indietro leggere, come `30m`, `6h` o `2d` | `1h` |
| `--reference <reference>` | No | Con `--compose`: mostra le righe di log che nominano il riferimento dato da un messaggio di errore | |
| `--fix` | No | Con `--compose`: propone ogni correzione che può fare, e la fa quando rispondi sì | |
| `--yes` | No | Con `--fix`: fa ogni correzione che propone senza chiedere | |
| `--bundle` | No | Con `--compose`: scrive anche un unico archivio da allegare a una richiesta di supporto. Su Kubernetes lo scrive `diagnose.sh --bundle` | |

### `oneuptime logs`

Interroga e segue in tempo reale i log dell'applicazione con filtri per servizio, gravità, intervallo temporale e ricerca testuale.

```bash
oneuptime logs [--service <name>] [--severity <level>] [--since <duration>] [--search <text>] [--limit <n>] [-f, --follow] [--interval <seconds>]
```

| Opzione | Obbligatorio | Che cos'è | Predefinito |
| --- | --- | --- | --- |
| `--service <name>` | No | Filtra per nome servizio o UUID | |
| `--severity <level>` | No | Filtra per gravità: `Trace`, `Debug`, `Information`, `Warning`, `Error` o `Fatal` | |
| `--since <duration>` | No | Durata relativa come `15m`, `1h`, `24h`, `7d`, oppure timestamp ISO | `1h` |
| `--search <text>` | No | Filtra i corpi dei log che corrispondono a questo testo | |
| `--limit <n>` | No | Numero massimo di voci di log per query | `50` |
| `-f, --follow` | No | Continua a interrogare nuovi log fino all'interruzione | |
| `--interval <seconds>` | No | Intervallo di polling in secondi quando `--follow` è attivo. Dopo ogni polling senza nuovi log, l'attesa raddoppia, fino a 30 secondi, e torna a questo intervallo quando arrivano nuovi log | `2` |

### `oneuptime completion`

Genera uno script di completamento shell per `bash`, `zsh`, `fish` o `powershell`. Lo script completa i comandi, i sottocomandi di una risorsa, le opzioni di ogni comando, i formati che `-o` accetta e le shell. Dopo `--context`, `context use` e `context delete` propone i contesti salvati in `~/.oneuptime/config.json`, che legge con `jq`, o con `node` dove `jq` non c'è, al momento del completamento, quindi propone anche un contesto salvato dopo che hai caricato lo script.

```bash
oneuptime completion <shell>
```

| Argomento | Obbligatorio | Che cos'è |
| --- | --- | --- |
| `<shell>` | Sì | Shell di destinazione: `bash`, `zsh`, `fish` o `powershell` |

Carica lo script nel file di avvio della tua shell:

| Shell | Riga da aggiungere |
| --- | --- |
| bash (`~/.bashrc`) | `eval "$(oneuptime completion bash)"` |
| zsh (`~/.zshrc`) | `eval "$(oneuptime completion zsh)"` |
| fish (`~/.config/fish/config.fish`) | `oneuptime completion fish \| source` |
| PowerShell (`$PROFILE`) | `oneuptime completion powershell \| Out-String \| Invoke-Expression` |

### `oneuptime version`

Stampa la versione della CLI, come fa `oneuptime --version`.

```bash
oneuptime version
```

### `oneuptime help`

Mostra la guida della CLI, o quella di un comando.

```bash
oneuptime help [command]
```

## Variabili d'ambiente

| Variabile | Che cosa fa |
| --- | --- |
| `ONEUPTIME_API_KEY` | La chiave API, quando nessun flag `--api-key` ne dà una |
| `ONEUPTIME_URL` | L'indirizzo del tuo OneUptime, quando nessun flag `--url` ne dà uno |
| `ONEUPTIME_TELEMETRY_INGESTION_KEY` | La chiave di acquisizione della telemetria con cui scrivono `oneuptime deploy`, `oneuptime dbt upload` e `oneuptime dsym upload`, quando nessun flag `--ingestion-key` ne dà una |
| `NO_COLOR` | Impostata a un valore qualsiasi, disattiva i colori |

## File

| File | Che cosa contiene |
| --- | --- |
| `~/.oneuptime/config.json` | I contesti salvati, le loro chiavi API e il contesto attuale |

## Codici di uscita

| Codice | Significato |
| --- | --- |
| `0` | Ha funzionato |
| `1` | Non è riuscito: OneUptime ha rifiutato la richiesta, oppure il comando era sbagliato |
| `2` | Nessuna chiave API utilizzabile: nessuna trovata, non valida o sotto il suo piano |
| `3` | Non trovato: OneUptime ha risposto `404` |

Vedi [Codici di uscita](/docs/cli/scripting#codici-di-uscita) per degli esempi.

## Passi successivi

:::cards
- [Panoramica della CLI](/docs/cli/index): Installare la CLI ed eseguire i primi comandi.
- [Operazioni sulle risorse](/docs/cli/resource-operations): Esempi di ogni operazione.
- [Scripting e CI/CD](/docs/cli/scripting): La CLI in script e pipeline.
:::
