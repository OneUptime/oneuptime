# Sviluppo locale

Esegui OneUptime dai sorgenti sul tuo computer per lavorarci. Lo stack di sviluppo costruisce ogni servizio dalla tua copia del repository. Per vedere una modifica, costruisci di nuovo l'immagine del servizio a cui appartiene.

Per eseguire invece una versione rilasciata, usa [Docker Compose](/docs/installation/docker-compose).

## Come funziona lo stack di sviluppo

`npm run dev` prepara la tua copia del repository, poi avvia lo stack definito in `Scripts/Dev/docker-compose.dev.yml`:

```mermaid title="Cosa fa npm run dev"
flowchart TB
    Dev["npm run dev"] --> Mode["Passare config.env a sviluppo"]
    Mode --> Prep["Preparare strumenti e Dockerfile"]
    Prep --> Build["Costruire le immagini mancanti"]
    Build --> Run["Avviare i container"]
    Src["Il tuo codice sorgente"] -.->|"copiato in"| Build
    Run --> Change["Dopo una modifica, ricostruire la sua immagine"]
```

| Fase | Cosa succede |
| --- | --- |
| Passaggio a sviluppo | Imposta `ENVIRONMENT=development` in `config.env`. |
| Preparazione | Chiede la tua password di sudo, installa gli strumenti mancanti (Git, curl, Node.js, Docker, gomplate, ts-node), esegue `git pull` sul tuo branch corrente, aggiunge a `config.env` le nuove impostazioni di `config.example.env` e genera un `Dockerfile` da ogni `Dockerfile.tpl`. |
| Build | Costruisce dai sorgenti un'immagine per ogni servizio che non ne ha ancora una. La prima build richiede un po' di tempo. |
| Esecuzione | Avvia i container. Ognuno esegue il codice con cui è stata costruita la sua immagine. |
| Dopo una modifica | Nulla si ricarica da solo: costruisci di nuovo l'immagine del servizio che hai modificato, come spiega [Lavorare sul codice](#lavorare-sul-codice). |

Quando la cartella `ee/` del repository è presente, l'App carica da lì l'Enterprise Edition. Imposta `ONEUPTIME_EDITION=community` in `config.env` per eseguire invece la Community Edition.

## Prima di iniziare

| Ti serve | Note |
| --- | --- |
| **Docker** | Docker Desktop su macOS e Windows, oppure Docker Engine con il plugin Docker Compose v2 su Linux. |
| **Node.js 26 o successivo, e npm** | La versione richiesta dal `package.json` del repository, e quella usata dalla CI. |
| **Git** | Per clonare il repository. |
| **Accesso sudo** | `npm run dev` chiede la tua password prima di installare qualsiasi cosa. |
| **Porte 80 e 443 libere** | Lo stack serve OneUptime su `http://localhost` (porta 80), e HTTPS sulla porta 443. |

## Avviare lo stack di sviluppo

:::steps
### Clonare il repository

```bash
git clone https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Creare config.env

```bash
cp config.example.env config.env
```

I valori di esempio funzionano così come sono per lo sviluppo. Puoi cambiarli, ma non è necessario.

### Avviare lo stack

```bash
npm run dev
```

Chiede la tua password di sudo, poi costruisce le immagini e avvia i container in background. Segui l'avvio dell'App con `docker logs -f oneuptime-app-1`.

### Aprire OneUptime

Apri il link di registrazione che l'App scrive nel suo log all'avvio, nella riga che inizia con `Create the admin account at`, e registrati. Solo un link che contiene il token di configurazione di `config.env` può creare il primo account. Il primo account diventa l'amministratore principale, che può aprire l'Admin Dashboard su `http://localhost/admin`.
:::

## Lavorare sul codice

I container eseguono il codice con cui sono state costruite le loro immagini, quindi salvare un file non cambia ancora nulla. Costruisci di nuovo l'immagine a cui appartiene la tua modifica e riavvia il suo container:

| Hai modificato | In | Comando |
| --- | --- | --- |
| Il server | `rust/`, `ee/Rust/` | `npm run build --services=app && npm run dev --services=app` |
| Una dashboard o le pagine di stato | `packages/App/FeatureSet/`, `packages/Common/` | `npm run build --services=app && npm run dev --services=app` |
| Questa documentazione | `packages/App/FeatureSet/Docs/Content/` | `npm run build --services=app && npm run dev --services=app` |
| La home page | `packages/Home/` | `npm run build --services=home && npm run dev --services=home` |

Indica ogni altro servizio come fa `Scripts/Dev/docker-compose.dev.yml`, ad esempio `probe-1`. Solo `test-server` recepisce una modifica quando la salvi: il suo codice sorgente è montato nel suo container.

Prima di aprire una pull request, verifica la modifica sul tuo computer, fuori dai container. Installa una volta le dipendenze necessarie: esegui `npm install` nella radice del repository, per ESLint, poi `npm run install-modules`, che elimina e reinstalla i `node_modules` di ogni pacchetto e richiede un po' di tempo.

:::steps
### Compilare ciò che hai modificato

Esegui il compilatore in ogni pacchetto che hai modificato, per esempio l'App:

```bash
cd packages/App
npm run compile
```

### Eseguire il lint solo sui tuoi file

Dalla radice del repository, esegui il lint dei file che il tuo branch ha modificato e correggi ciò che ESLint sa correggere:

```bash
npm run fix-lint:changed
```

Prende ogni file che differisce da `origin/main`, con o senza commit, ed esegue ESLint una volta per ogni progetto TypeScript a cui appartengono: un solo `npx eslint` sui file di più pacchetti esaurisce la memoria. Per eseguire il lint di altri file allo stesso modo, indicali dopo `--`:

```bash
node Scripts/Lint/LintByProject.js --fix -- packages/App/path/to/File.ts
```

Evita `npm run lint` e `npm run fix-lint`: eseguono il lint dell'intero repository.

### Eseguire i test che coprono la modifica

Dal pacchetto, esegui i file di test che contano invece dell'intera suite:

```bash
cd packages/App
npx jest Tests/path/to/YourChange.test.ts
```
:::

### Compilare il server Rust

Il server è scritto in Rust: i suoi crate sono in `rust/`, quelli dell'Enterprise Edition in `ee/Rust/`. Lo stack di sviluppo lo compila dalla tua copia del repository in un container Linux (`rust/Dockerfile.app`), anche su macOS.

Per compilarlo con `cargo` fuori dai container, usa Linux. Su Debian o Ubuntu, installa `build-essential`, `pkg-config` e `libssl-dev`, e Rust con rustup, che prende la versione da `rust/rust-toolchain.toml`. Su macOS, esegui `cargo` in una VM Linux o in un container Linux: un `cargo build` nativo su macOS non funziona ancora ([#14564](https://github.com/OneUptime/oneuptime/issues/14564)).

```bash
cd rust
cargo build -p oneuptime
```

### Migrazioni del database

[Database migrations](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/Docs/migrations/README.md), nel repository, spiega come scriverne una e di che cosa ha bisogno la release precedente per continuare a funzionare. In breve:

| Database | Come aggiungere una migrazione |
| --- | --- |
| PostgreSQL | In `rust/`, esegui `cargo run --bin oneuptime -- generate schema-unpack` e modifica lo schema che scrive. Riprendilo con `generate schema-pack`, poi esegui `generate all`, entrambi allo stesso modo. Scrivi le istruzioni in `rust/crates/ou-db-pg/migrations/<timestamp>-<Name>.sql` ed elenca il file in `rust_schema_migrations()` in `rust/crates/ou-db-pg/src/release.rs`: non viene eseguito finché non è elencato lì. |
| ClickHouse | Aggiungi una voce a `BUILTIN_CLICKHOUSE_MIGRATIONS` in `rust/crates/ou-db-ch/src/schema.rs`, sul modello di quelle esistenti. |

## Riferimento

### Comandi

Eseguili dalla radice del repository.

| Attività | Comando |
| --- | --- |
| Avviare lo stack, o applicare modifiche a `config.env` | `npm run dev` |
| Vedere una modifica a un servizio, ad esempio `app` | `npm run build --services=app && npm run dev --services=app` |
| Ricostruire tutte le immagini, dopo un cambio di dipendenze | `npm run build`, poi `npm run dev` |
| Ricostruire le immagini da zero | `npm run force-build-dev`, poi `npm run dev` |
| Elencare i container in esecuzione | `docker ps` |
| Seguire i log di un servizio | `docker logs -f oneuptime-app-1` |
| Fermare lo stack e rimuoverne i container | `npm run down` |

`npm run down` conserva i tuoi dati: i volumi di PostgreSQL e ClickHouse rimangono.

### Porte

Lo stack di sviluppo pubblica gli archivi di dati, così puoi collegarti con i tuoi strumenti. Le password sono in `config.env`.

| Servizio | Indirizzo | Accesso con |
| --- | --- | --- |
| OneUptime | `http://localhost` | L'account che hai creato |
| PostgreSQL | `localhost:5400` | Utente `postgres`, database `oneuptimedb`, password `DATABASE_PASSWORD` |
| ClickHouse | `localhost:8189` (HTTP), `localhost:9034` (nativo) | Utente `default`, database `oneuptime`, password `CLICKHOUSE_PASSWORD` |
| Valkey | `localhost:6310` | Password `VALKEY_PASSWORD` |

## Risoluzione dei problemi

:::details npm run dev si ferma su git pull
`npm run dev` esegue `git pull` sul tuo branch corrente prima della build. Git rifiuta su un branch senza upstream, o quando il pull sovrascriverebbe le tue modifiche non salvate in un commit. Imposta l'upstream del branch (per esempio facendone il push con `git push -u origin <branch>`) oppure esegui il commit del tuo lavoro, poi esegui di nuovo `npm run dev`.
:::

:::details npm run dev si ferma mentre installa uno strumento
Installa tu stesso quello strumento, per esempio gomplate o ts-node, ed esegui di nuovo `npm run dev`: salta ogni strumento già installato.
:::

:::details Un servizio non funziona dopo aver cambiato le sue dipendenze
Le immagini contengono ancora le vecchie dipendenze. Ricostruiscile con `npm run build`, poi riavvia lo stack con `npm run dev`. Se non basta, ricostruisci da zero con `npm run force-build-dev`.
:::

:::details La porta 80 o 443 è già in uso
Un altro programma sul tuo computer, spesso un server web locale, occupa la porta. Fermalo, poi esegui di nuovo `npm run dev`.
:::

## Passaggi successivi

:::cards
- [Architettura self-hosted](/docs/self-hosted/architecture): Come si combinano i servizi che hai appena avviato.
- [Docker Compose](/docs/installation/docker-compose): Eseguire una versione rilasciata su un server.
- [Riferimento API](/docs/api-reference/api-reference): Chiamare l'API della tua istanza locale.
:::
