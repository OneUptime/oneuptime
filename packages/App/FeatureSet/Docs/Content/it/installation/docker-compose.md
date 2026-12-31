# Docker Compose

Esegui un'istanza OneUptime completa e gratuita su un unico server Linux con Docker Compose. Questa pagina ti porta da un server appena creato a un'istanza funzionante, poi tratta HTTPS, l'hardening per la produzione, i backup, gli aggiornamenti e la rimozione. Per lavorare invece sul codice di OneUptime, vedi [Sviluppo locale](/docs/installation/local-development).

:::cards
- [Installare OneUptime](#installare-oneuptime): Da un server appena creato al tuo primo account, in cinque passi.
- [Configurare HTTPS](#configurare-https): Lascia che OneUptime ottenga un certificato, o metti davanti il tuo proxy.
- [Checklist per la produzione](#checklist-per-la-produzione): Cosa sistemare prima che arrivi il traffico reale.
- [Aggiornare OneUptime](#aggiornare-oneuptime): Passa all'ultima release.
:::

## Come funziona

Docker Compose esegue ogni parte di OneUptime come container sul tuo server. Tutto il traffico entra dal container `ingress`, che lo instrada verso l'`app`. L'app conserva i suoi dati in PostgreSQL e ClickHouse. Una sonda inclusa esegue i controlli dei tuoi monitor e riporta i risultati tramite l'ingress.

```mermaid title="Il deployment con Docker Compose"
flowchart TB
    Users["Utenti<br/>e agent"]
    Proxy["Il tuo<br/>reverse<br/>proxy,<br/>facoltativo"]
    Targets["Siti che<br/>monitori"]
    subgraph Server["Il tuo server"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1,<br/>browser-runner"]
        Runner["global-runner"]
        subgraph Data["Datastore"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"senza proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    Probe -->|risultati| Ingress
    Runner -->|job| App
    Probe -->|controlli| Targets
    Data ~~~ Probe
    Data ~~~ Runner
```

| Servizio | Immagine | Cosa fa |
| --- | --- | --- |
| `ingress` | `oneuptime/nginx` | Riceve tutto il traffico sulle porte 80 e 443 e lo instrada verso l'app. Serve HTTPS quando OneUptime gestisce il certificato. |
| `app` | `oneuptime/app` | La dashboard, l'API, le pagine di stato, l'ingestione della telemetria e i worker in background. |
| `probe-1` | `oneuptime/probe` | Una sonda globale che esegue i controlli dei tuoi monitor. Usa la rete dell'host. |
| `browser-runner` | `oneuptime/browser-runner` | I browser in cui `probe-1` esegue i monitor sintetici: Chromium e Firefox. Lo raggiunge solo `probe-1`. Una sonda che esegui tu ha bisogno di uno suo: vedi [Eseguire i monitor sintetici](/docs/probe/custom-probe#eseguire-i-monitor-sintetici). |
| `global-runner` | `oneuptime/runner` | Il Runner globale incluso, che esegue i passaggi JavaScript dei runbook e le correzioni del codice di OneUptime AI per ogni progetto. |
| `postgres` | `postgres:17` | Configurazione e stato: monitor, incidenti, utenti. Conservati nel volume `postgres`. |
| `clickhouse` | `clickhouse/clickhouse-server:26.8.80.15` | Telemetria: log, metriche, trace ed eccezioni. Conservata nel volume `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | Una cache condivisa da più server OneUptime. Una sola `app` tiene la cache nel proprio processo, quindi questo servizio non si avvia da solo: lo avvia il profilo `ha` in `COMPOSE_PROFILES`, e così qualsiasi profilo dell'overlay di scala. |

Una nuova installazione esegue `postgres:17`: `npm start` imposta `POSTGRES_VERSION=17` in `config.env` prima del primo avvio di PostgreSQL. Un'installazione il cui `config.env` non ha `POSTGRES_VERSION` esegue `postgres:15` finché `npm run upgrade-postgres` non la sposta a PostgreSQL 17 e al volume `postgres-17`, come descrive [Sposta PostgreSQL a una versione principale più recente](#sposta-postgresql-a-una-versione-principale-più-recente). L'avvio rapido autonomo esegue `postgres:15`.

Senza Valkey, l'`app` tiene nella propria memoria ciò che terrebbe Valkey. Quando si ferma lo scrive in PostgreSQL, quindi riavviando o aggiornando OneUptime non si perde nulla. Se viene terminata di colpo o il suo server si guasta, tutti quelli che stava per avvisare vengono avvisati lo stesso: si perdono solo gli ultimi secondi di alcuni conteggi, e chi stava accedendo in quel momento ricomincia. Se in seguito dai a OneUptime un Valkey, o lo disattivi di nuovo, anche i conteggi si spostano, e ciò che non deve andare perso resta in PostgreSQL.

> [!NOTE]
> Per eseguire il servizio `valkey`, aggiungi `ha` a `COMPOSE_PROFILES` e imposta `VALKEY_HOST=valkey` in `config.env`. Esegue [Valkey](https://valkey.io), il fork con licenza BSD di Redis 7.2, configurato tramite le impostazioni `VALKEY_*`. Va bene qualsiasi server che parli il protocollo Redis: punta `VALKEY_HOST` a un Redis gestito se preferisci. Fino alla 13.0.0 queste impostazioni si chiamavano `REDIS_*`; i vecchi nomi vengono ancora letti e il container risponde ancora al nome host `redis`. Un `config.env` più vecchio non richiede modifiche: quando il suo `VALKEY_HOST` o `REDIS_HOST` indica il servizio `valkey` e nulla lo avvia, `npm start` svuota quell'impostazione e lo dice.

Per la produzione su larga scala, o quando ti serve l'alta disponibilità, usa invece il [chart Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) su Kubernetes: Docker Compose esegue una sola copia di ogni servizio su un unico server. Vedi [Trasferire OneUptime](/docs/installation/move) per trasferire un'installazione, con i suoi dati e le sue chiavi.

## Requisiti

Scegli la dimensione del server in base a ciò che ci farai girare. È la telemetria (log, metriche, trace) a determinare memoria e disco; consulta [Dimensionamento e pianificazione della capacità](/docs/installation/sizing) quando conosci i tuoi volumi.

| | Consigliato | Minimo per un homelab |
| --- | --- | --- |
| **Memoria** | 16 GB | 8 GB |
| **CPU** | 8 core | 4 core |
| **Disco** | 400 GB | 20 GB |
| **Sistema** | Ubuntu 22.04, o un altro Linux basato su Debian, Ubuntu o RHEL | Lo stesso |
| **Architettura** | x86-64 (`amd64`) o ARM (`arm64`) | La stessa |

Il minimo per un homelab va bene per un uso personale e sperimentale: c'è chi fa girare OneUptime su un Raspberry Pi.

Docker conserva i database di OneUptime nella sua cartella dei dati, `/var/lib/docker`, sul disco di sistema, a meno che tu non la sposti. Quando il disco grande del server è un altro, vedi [Mettere i dati di OneUptime su un disco dedicato](#mettere-i-dati-di-oneuptime-su-un-disco-dedicato) prima del primo avvio.

Ti servono anche:

- **Docker** con il plugin **Docker Compose v2** (il comando `docker compose`).
- **Git**, per scaricare OneUptime.
- **Node.js e npm**, che eseguono gli script `npm start` e `npm run update` che avvolgono Docker Compose.
- **Porte 80, 443 e 4317** libere sul server. La tabella qui sotto elenca ogni porta che OneUptime usa sull'host.

| Porta dell'host | Usata da | Impostazione | A cosa serve |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | La dashboard, l'API, l'ingestione della telemetria e la validazione di Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS per la tua istanza quando OneUptime gestisce il certificato, e per le pagine di stato e le dashboard su domini personalizzati. |
| 4317 | `ingress` | `ONEUPTIME_OTLP_GRPC_PORT` | OTLP su gRPC senza TLS, dagli exporter OpenTelemetry e dal tuo proxy. Lascia vuota l'impostazione per chiuderla. Vedi [Inviare OTLP su gRPC](#inviare-otlp-su-grpc). |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Permette a `npm run backup` e a `restore.sh` di raggiungere PostgreSQL dal server stesso. È pubblicata solo su `127.0.0.1`. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | Il server proprio della sonda. Niente fuori dal server ne ha bisogno. |
| 4100 | `browser-runner` | `GLOBAL_PROBE_1_BROWSER_RUNNER_PORT` | Dove `probe-1` gli passa i controlli sintetici, solo su `127.0.0.1`. Quando un altro programma occupa la porta, `npm start` lo dice: imposta qui una porta libera. |
| 5140, UDP e TCP | `probe-1` | `GLOBAL_PROBE_1_SYSLOG_RECEIVER_PORT` | Il syslog dei tuoi dispositivi di rete. Vedi [Eventi di rete](/docs/monitor/network-events). |
| 2055, 4739 e 6343, UDP | `probe-1` | `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT`, `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT` | NetFlow, IPFIX e sFlow dai tuoi dispositivi di rete. Vedi [Traffico di rete](/docs/monitor/network-traffic). |
| 162, UDP | `probe-1` | `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT` | Trap SNMP. Se un altro programma del server occupa la porta, impostane una sopra la 1024, come `1162`, e invia lì le trap dei tuoi dispositivi. Vedi [Monitor dispositivi di rete](/docs/monitor/network-device-monitor). |

`probe-1` usa la rete dell'host, quindi è in ascolto di syslog, record di flusso e trap SNMP su ogni indirizzo del server. Lascia che solo i tuoi dispositivi di rete raggiungano quelle porte attraverso il tuo firewall. Per chiudere un ricevitore, imposta la sua impostazione a `false` in `config.env` ed esegui `npm start`: `GLOBAL_PROBE_1_SYSLOG_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED` (tutte e tre le porte di flusso) o `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED`. Una porta di flusso impostata a `0` chiude solo quella porta. L'overlay a bassa RAM, `docker-compose.low-ram.yml`, tiene disattivati il ricevitore syslog e il collector di flussi.

Queste porte non devono essere per forza libere. Quando un altro programma ne occupa una, quel ricevitore resta spento e il resto di OneUptime funziona. Il log della sonda dice quale porta non è riuscita ad aprire, e `npm run doctor` indica l'impostazione che la sposta.

C'è anche una [guida video](https://youtu.be/j1SWmMW2oL4) dell'installazione.

## Installare OneUptime

Su un server nuovo con Ubuntu, Debian o una distribuzione basata su RHEL, un solo comando può eseguire per te i passi qui sotto. Installa Docker, Git e Node.js se mancano, clona il branch release in una cartella `oneuptime`, chiede l'indirizzo che le persone useranno ed esegue `npm start`:

```bash
curl -fsSL https://oneuptime.com/install.sh | bash
```

Chiede anche l'email e la password dell'account amministratore e il tuo server di posta; puoi saltare l'uno o l'altro con Invio. Quando OneUptime è attivo, esegue `npm run finish-setup`. Questo controlla l'account amministratore, HTTPS, l'email con un'email di prova all'amministratore, la sonda e i backup, e aspetta qualche minuto ciò che arriva da solo, come il certificato di Let's Encrypt. Termina con un unico riepilogo che dice cosa fare per ogni punto non ancora a posto. Esegui `npm run finish-setup` nella cartella `oneuptime` per controllare di nuovo.

Per installare senza domande, per esempio da cloud-init, passa le risposte come variabili d'ambiente. I commenti all'inizio dello script di installazione le elencano tutte. Questo comando configura HTTPS con Let's Encrypt, l'account amministratore e l'email, e disattiva la registrazione:

```bash
curl -fsSL https://oneuptime.com/install.sh | \
  ONEUPTIME_HOST=oneuptime.example.com \
  ONEUPTIME_HTTPS_MODE=letsencrypt \
  ONEUPTIME_FIRST_ADMIN_EMAIL=admin@example.com \
  ONEUPTIME_FIRST_ADMIN_PASSWORD='a passphrase of 15 characters or more' \
  ONEUPTIME_SMTP_HOST=smtp.example.com \
  ONEUPTIME_SMTP_USERNAME=alerts@example.com \
  ONEUPTIME_SMTP_PASSWORD='your mail password' \
  ONEUPTIME_DISABLE_SIGNUP=true \
  bash
```

Su un server con systemd, il programma di installazione fa anche avviare Docker a ogni boot (`systemctl enable docker`), così OneUptime torna attivo dopo un riavvio.

Questo è il modo di eseguire OneUptime in produzione: il programma di installazione prepara l'[installazione completa dal repository](#installazione-completa-dal-repository) qui sotto, che `npm run update`, `npm run backup`, `npm run restore` e `npm run doctor` mantengono in funzione. L'[avvio rapido autonomo](#avvio-rapido-autonomo-senza-clonazione-senza-nodejs) serve per provare OneUptime.

### Avvio rapido autonomo (senza clonazione, senza Node.js)

L'avvio rapido esegue OneUptime da un solo file, per provarlo: per un server su cui fai affidamento, usa il programma di installazione qui sopra. L'avvio rapido non ha nessuno degli strumenti dell'installazione completa:

- `npm run update`, che aggiunge le nuove impostazioni, applica i valori predefiniti cambiati e si ferma prima che un aggiornamento salti una versione principale: [Aggiornare l'avvio rapido](#aggiornare-lavvio-rapido) scarica invece di nuovo il file.
- `npm run backup` e `npm run restore`, e ciò che Configurazione del server nell'Admin Dashboard mostra dei loro backup: [Fare il backup dell'avvio rapido](#fare-il-backup-dellavvio-rapido) lo fa a mano.
- `npm run doctor`, e i controlli che `npm start` esegue prima e dopo aver avviato OneUptime: l'avvio rapido ha un doctor tutto suo, più sotto.
- Limiti di memoria dimensionati sul server: con meno di 16 GB di memoria, impostali tu in `.env`, come mostra l'intestazione del file.
- Gli overlay low-RAM e scale.
- OTLP su gRPC sulla porta 4317, che l'installazione completa apre: l'avvio rapido la apre solo finché `.env` imposta `ONEUPTIME_OTLP_GRPC_PORT`, come mostra l'intestazione del file.

Se disponi già di Docker con il plugin Compose v2 e vuoi avviare OneUptime senza clonare il repository né installare Node.js sull'host, scarica il file autonomo `compose.quickstart.yml`, con accanto il profilo seccomp della sonda, e avvialo in quella cartella:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

Al primo avvio, `init-secrets` genera segreti casuali a 256 bit in volumi Docker persistenti così che i riavvii li riutilizzino automaticamente, e la configurazione di ClickHouse è incorporata direttamente nel file Compose. Il servizio `browser-runner` esegue i browser dei tuoi monitor sintetici isolati come nell'installazione completa, con il profilo seccomp in `compose.quickstart.seccomp.json`: tienilo nella stessa cartella, altrimenti l'avvio si ferma prima di cambiare qualcosa.

Per impostare un `HOST` personalizzato, HTTPS, porte, l'email o i tuoi segreti, posiziona un normale file `.env` accanto a `compose.quickstart.yml` ed esegui di nuovo `docker compose -f compose.quickstart.yml up -d`. Ogni impostazione che [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) prevede per l'app, l'ingress, la sonda e il runner funziona lì, con lo stesso valore predefinito dell'installazione completa. Metti tra apici singoli un valore che contiene un `$` o un `#`, come `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: senza, Compose legge il `$` come l'inizio di una variabile e il `#` come l'inizio di un commento.

Poi crea l'account amministratore con il link di registrazione che l'app scrive nel suo log quando è attiva: solo quel link, che contiene il token di configurazione del server, può creare il primo account. Questo comando lo trova:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

Quando qualcosa non funziona, esegui il doctor dell'avvio rapido accanto a `compose.quickstart.yml`. Gira sull'immagine di OneUptime stessa, sulla rete dell'avvio rapido, quindi non gli servono né il repository né Node.js:

```bash
docker compose -f compose.quickstart.yml run --rm doctor
```

Controlla che PostgreSQL e ClickHouse rispondano (e Valkey, se `.env` ne indica uno) e che l'app sia pronta, chiede a OneUptime che cosa vede di sé, come fa `npm run doctor`, ed elenca ciò che non va, dal più grave, ciascuno con la sua soluzione, poi ciò che è utile sapere ma non è un guasto, segnato con •, come quali prodotti sono disattivati. Esce con `1` quando qualcosa segnato con ✗ va corretto, e accetta `--json` e `--quiet` come fa `npm run doctor`. Non vede i container stessi, e dice di eseguire `docker compose -f compose.quickstart.yml ps` per vederli, a meno che tu non gli dia il socket di Docker, in sola lettura, per quell'esecuzione:

```bash
docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
```

:::details Eseguire l'avvio rapido autonomo su Unraid con Compose Manager
Installa Compose Manager (o Compose Manager Plus) dalla scheda Apps di Unraid, quindi crea cartelle persistenti su una condivisione `appdata` su SSD o cache in modo che PostgreSQL, ClickHouse e i segreti generati restino fuori da `docker.img`:

```bash
mkdir -p /mnt/user/appdata/oneuptime/{postgres,clickhouse,server-secrets,agent-secrets}
```

In Unraid apri Docker, fai clic su Add Stack e chiama lo stack `oneuptime`. Incolla `https://oneuptime.com/compose.quickstart.yml` nella scheda Compose e sostituisci il blocco `volumes:` in fondo con questo: i dati e i segreti vanno in quelle cartelle, e gli altri volumi restano in `docker.img`:

```yaml title="compose.quickstart.yml"
volumes:
  postgres:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/postgres
  clickhouse:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/clickhouse
  server-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/server-secrets
  agent-secrets:
    driver: local
    driver_opts:
      type: none
      o: bind
      device: /mnt/user/appdata/oneuptime/agent-secrets
  runner-secrets:
  postgres-secrets:
  clickhouse-secrets:
  valkey-secrets:
  ingress-secrets:
  valkey:
  clamav:
  browser-runner-key:
  telemetry-wal:
```

Lo stack ha bisogno anche di `compose.quickstart.seccomp.json`, il profilo di sicurezza dei browser della sonda, accanto al suo file Compose: senza, non parte nulla. Scaricalo nella cartella dello stack dal terminale di Unraid (questa è quella di uno stack chiamato `oneuptime`; se hai scelto un altro nome o un'altra cartella, usa quella):

```bash
curl -fsSL https://oneuptime.com/compose.quickstart.seccomp.json -o /boot/config/plugins/compose.manager/projects/oneuptime/compose.quickstart.seccomp.json
```

La WebGUI di Unraid occupa le porte 80 e 443, quindi sposta OneUptime su altre porte nella scheda ENV e imposta `HOST` sull'indirizzo e la porta del tuo Unraid (oppure metti il tuo reverse proxy davanti con `HOST=oneuptime.example.com`, `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` e `TRUSTED_PROXY_HOPS=2`):

```ini title=".env"
HOST=192.168.1.50:8080
HTTP_PROTOCOL=http
ONEUPTIME_HTTP_PORT=8080
STATUS_PAGE_HTTPS_PORT=8443
```

In `compose.quickstart.yml`, `probe-1` raggiunge `ingress` tramite la rete bridge interna `oneuptime`, quindi spostare le porte dell'host non disconnette la sonda inclusa. Fai clic su Compose Up e apri `http://192.168.1.50:8080`.
:::

### Installazione completa dal repository

:::steps
### Clona il branch release

Il branch `release` contiene i file dell'ultima release.

```bash
git clone --depth 1 --single-branch --branch release https://github.com/OneUptime/oneuptime.git
cd oneuptime
```

### Crea config.env

Tutte le impostazioni di OneUptime si trovano in `config.env`. Parti dall'esempio:

```bash
cp config.example.env config.env
```

`config.env` conterrà ogni password e chiave della tua installazione. `npm start` lo rende leggibile e scrivibile solo da te (modo `600`) prima di scriverle, e avvisa quando un `config.env` è leggibile da altri utenti del server. Vedi [Tenere i segreti nel tuo archivio dei segreti](/docs/self-hosted/hardening#tenere-i-segreti-nel-tuo-archivio-dei-segreti).

`config.example.env` elenca le impostazioni che la maggior parte delle installazioni cambia. Ogni altra impostazione che il server di OneUptime legge funziona anche in `config.env`, come `IDENTITY_LOGIN_RATE_LIMIT_PER_IP_PER_WINDOW=50` per il limite di frequenza degli accessi: `npm start` la passa a OneUptime, e un'impostazione che non imposti mantiene il suo valore predefinito.

Il [Riferimento delle impostazioni](/docs/self-hosted/settings-reference) elenca ogni impostazione, con il suo valore predefinito e il valore del chart Helm che la imposta.

`npm start` avvisa di un nome in `config.env` che nessuna parte di OneUptime legge, e indica l'impostazione che probabilmente intendevi:

```text
  ! PORT in config.env is not a setting OneUptime reads, so it does nothing. Did you mean ONEUPTIME_HTTP_PORT?
```

È solo un avviso: OneUptime si avvia. `npm run doctor` dice lo stesso, con la correzione. Le sonde e il runner che Docker Compose avvia prendono le proprie impostazioni `GLOBAL_PROBE_1_...`, `GLOBAL_PROBE_2_...` e `GLOBAL_RUNNER_...`; per dare a uno di loro un'altra impostazione, aggiungila all'`environment` di quel servizio in un `docker-compose.override.yml`.

### Imposta il nome host

Apri `config.env` e imposta `HOST` sul nome di dominio o sull'indirizzo IP che verrà usato per raggiungere OneUptime, senza `http://`. Lascia `localhost` solo per provare OneUptime sul tuo computer. Un indirizzo IPv6 va tra parentesi quadre, come in un indirizzo web, con l'eventuale porta dopo di esse: `HOST=[2001:db8::1]:8080`.

```ini title="config.env"
HOST=oneuptime.example.com
```

### Avvia OneUptime

:::tabs
@tab npm
```bash
npm start
```
@tab Docker CLI
```bash
sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d
```
Prima del primo avvio, sostituisci tu i secret segnaposto, come mostra [Genera secret casuali](#genera-secret-casuali): solo `npm start` lo fa per te.

Un semplice `docker compose` legge `.env`, non `config.env`. Per eseguirlo senza `WithConfig.sh`, collega una volta l'uno all'altro: `ln -s config.env .env`. Non aggiunge comunque l'overlay a bassa RAM (`ONEUPTIME_COMPOSE_OVERLAY=low-ram`), e le variabili esportate dalla shell hanno la precedenza su quelle di `.env`. Se dipendi da una delle due cose, usa `npm start` o `sh Scripts/Install/WithConfig.sh docker compose ...`.
:::

`npm start` controlla prima il server: Docker, la memoria, lo spazio su disco, le porte che OneUptime usa e `HOST`. Si ferma davanti a tutto ciò che impedirebbe a OneUptime di funzionare, e dice cosa cambiare. Poi dà a ogni secret segnaposto di `config.env` un valore casuale proprio, avvia OneUptime e attende che ogni parte risponda. Il primo avvio richiede diversi minuti, mentre Docker scarica le immagini e OneUptime crea i suoi database. Termina con **OneUptime is up!** e l'indirizzo da aprire.

### Crea il primo account

Apri il link di registrazione che `npm start` stampa dopo **OneUptime is up!**, come `http://localhost/accounts/register?setup=...`, e registrati. Il primo account di una nuova istanza ne diventa l'amministratore principale, che può aprire l'Admin Dashboard su `/admin`. Solo un link che contiene il token di configurazione del server, `ONEUPTIME_SETUP_TOKEN` in `config.env`, può creare quell'account: una registrazione senza di esso viene rifiutata, così nessuno che trovi il tuo server per primo può farsene amministratore. `npm run status-check` stampa di nuovo il link. Quando il server ha un account, il token non viene più usato.

Per creare l'account senza browser, imposta `ONEUPTIME_FIRST_ADMIN_EMAIL` e `ONEUPTIME_FIRST_ADMIN_PASSWORD` (da 15 a 100 caratteri) in `config.env` prima del primo avvio: OneUptime crea l'account all'avvio, e poi puoi eliminare la password da `config.env`. Il programma di installazione su `https://oneuptime.com/install.sh` li chiede.

Chiunque possa raggiungere la pagina può registrarsi dopo di te. Per impedirlo, apri l'Admin Dashboard, vai in **Impostazioni > Autenticazione** e disattiva **Consenti la registrazione**. Le persone che inviti in un progetto possono comunque creare il proprio account. Per avere la registrazione disattivata fin dal primo avvio, imposta `DISABLE_SIGNUP=true` in `config.env` prima di esso: OneUptime lo legge una volta sola, finché il server è nuovo, e da quel momento decide l'interruttore.

Poi completa la configurazione del server su `/admin/setup`, dove si configurano e si provano email, SMS e chiamate: vedi [Completare la configurazione del server](/docs/installation/self-hosting-guide#completare-la-configurazione-del-server).
:::

### Genera secret casuali

`config.example.env` contiene ogni secret come segnaposto, pubblico su GitHub. `npm start` dà a ciascuno un valore casuale proprio prima di avviare qualsiasi cosa, e nomina le impostazioni che ha compilato:

| Impostazione | Cosa protegge |
| --- | --- |
| `ONEUPTIME_SECRET` | Le chiamate tra i servizi di OneUptime. |
| `ENCRYPTION_SECRET` | I secret che OneUptime conserva, come i token delle integrazioni e le password SMTP, e i token di accesso che emette. |
| `DATABASE_PASSWORD`, `CLICKHOUSE_PASSWORD`, `VALKEY_PASSWORD` | I tre datastore. |
| `REGISTER_PROBE_KEY` | La registrazione delle sonde presso la tua istanza. |
| `GLOBAL_PROBE_1_KEY`, `GLOBAL_PROBE_2_KEY` | Le sonde globali che Docker Compose può eseguire (`probe-1` è attiva per impostazione predefinita). |
| `GLOBAL_RUNNER_KEY` | Il Runner globale incluso, che esegue i passaggi JavaScript e le correzioni del codice con l'IA di tutti i progetti. |
| `ONEUPTIME_SETUP_TOKEN` | La creazione del primo account di un nuovo server, il suo amministratore: può farlo solo un link di registrazione che lo contiene. Non viene più usato quando il server ha un account. |

> [!IMPORTANT]
> Conserva i segreti una volta che OneUptime è partito. PostgreSQL prende la sua password solo quando crea il suo database, e cambiare in seguito il solo `ENCRYPTION_SECRET` rende illeggibile ogni valore cifrato con quello vecchio: ruotalo invece con `npm run rotate-encryption-secret`, che cifra di nuovo ogni valore salvato con la nuova chiave. Per questo `npm start` imposta `DATABASE_PASSWORD` ed `ENCRYPTION_SECRET` solo su una nuova installazione, prima che PostgreSQL crei il suo database.

Con la Docker CLI, rendi `config.env` solo tuo e sostituisci tu i segnaposto prima del primo avvio:

```bash
chmod 600 config.env
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

L'ultimo comando stampa `0`: non è rimasto alcun segnaposto. Il ciclo usa GNU `sed`, presente su ogni server Linux, che mantiene il modo del file.

## Configurare HTTPS

OneUptime serve HTTP semplice finché non scegli uno dei tre modi per aggiungere HTTPS:

| | Lasciare che OneUptime ottenga un certificato | Usare il tuo certificato | Usare il tuo reverse proxy |
| --- | --- | --- | --- |
| **Dove termina TLS** | All'`ingress` di OneUptime, con un certificato Let's Encrypt gratuito che rinnova da solo | All'`ingress` di OneUptime, con un certificato che gli fornisci tu: della tua autorità di certificazione, un wildcard o uno che hai acquistato | Al tuo proxy: Caddy, Nginx o un load balancer |
| **Ti serve** | Un nome di dominio pubblico che punta al server, e le porte 80 e 443 raggiungibili da internet | Un certificato per il tuo dominio e la sua chiave privata | Un proxy, e un certificato per il tuo dominio |
| **Impostazioni** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Pagine di stato su domini personalizzati** | Funzionano senza altra configurazione | Certificati gratuiti con `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, oppure uno caricato da te per ogni dominio | Anche quei domini deve servirli il tuo proxy: vedi [Domini personalizzati dietro il tuo proxy](#domini-personalizzati-dietro-il-tuo-proxy) |

Se metti pagine di stato o dashboard su domini personalizzati, lasciare che OneUptime gestisca TLS è la configurazione più semplice: l'ingress ordina e serve da solo i certificati di quei domini.

Con `HTTP_PROTOCOL=https`, OneUptime costruisce link HTTPS, mantiene i cookie di accesso su HTTPS e chiede ai browser di raggiungere il tuo `HOST` solo in HTTPS. Un browser vi si attiene per un anno, su ogni porta di quel nome, quindi se un giorno `HOST` dovrà di nuovo rispondere in HTTP semplice, imposta `HSTS_MAX_AGE_SECONDS=0` in `config.env` un po' di tempo prima: i browser dimenticano la regola alla visita successiva.

### Lasciare che OneUptime ottenga un certificato

:::steps
#### Punta il tuo dominio al server

Crea un record DNS `A` (o `AAAA` per IPv6) per il tuo dominio, con l'indirizzo IP pubblico del server come valore. Con un record `AAAA`, attiva anche IPv6 per OneUptime: vedi [Indirizzi dei visitatori](#indirizzi-dei-visitatori).

#### Attiva l'ottenimento dei certificati

Imposta questi valori in `config.env`:

```ini title="config.env"
HOST=oneuptime.example.com
PROVISION_SSL=true
HTTP_PROTOCOL=https
LETS_ENCRYPT_NOTIFICATION_EMAIL=ops@yourdomain.com
```

`HOST` deve essere un nome di dominio: OneUptime non può ottenere un certificato per un indirizzo IP o per `localhost`. Se `LETS_ENCRYPT_ACCOUNT_KEY` resta vuoto, OneUptime crea da sé la chiave del suo account Let's Encrypt e la conserva nel suo database, cifrata con `ENCRYPTION_SECRET`, così anche un backup del database la conserva: `npm start` non scrive alcuna chiave in `config.env`. `LETS_ENCRYPT_NOTIFICATION_EMAIL` riceve gli avvisi di rinnovo di Let's Encrypt.

#### Riavvia con le nuove impostazioni

```bash
npm start
```

#### Apri la tua istanza in HTTPS

Apri `https://oneuptime.example.com`. OneUptime ordina il certificato all'avvio e poi lo controlla ogni ora, rinnovandolo quando mancano meno di 30 giorni. Finché non arriva il primo certificato, di solito entro pochi minuti, l'ingress serve un certificato autofirmato temporaneo e il browser ti avvisa.
:::

### Ordinare i certificati da un altro server ACME, o tramite DNS

OneUptime ordina il certificato di `HOST` e quelli dei domini personalizzati a Let's Encrypt, che verifica ogni nome connettendosi a esso sulla porta 80 da internet. Alcune impostazioni in `config.env` cambiano questo comportamento:

- **Un altro server ACME.** `ACME_DIRECTORY_URL` li ordina a un'autorità di certificazione tua che parla ACME, come step-ca, HashiCorp Vault o Active Directory Certificate Services, che un server senza accesso a internet può raggiungere; oppure a una pubblica che chiede un external account binding, come ZeroSSL o Sectigo.
- **Il nome di `HOST` tramite DNS (DNS-01).** `ACME_DNS_PROVIDER` dimostra il nome di `HOST` con il record TXT `_acme-challenge.<HOST>`, che OneUptime aggiunge tramite l'API del tuo provider DNS prima della verifica e rimuove dopo, così la porta 80 può restare chiusa a internet. Funziona con Cloudflare e Amazon Route 53. I domini personalizzati sono nomi dei loro proprietari, in zone in cui OneUptime non può scrivere: vengono ancora verificati sulla porta 80.

Impostale accanto alle impostazioni di [Lasciare che OneUptime ottenga un certificato](#lasciare-che-oneuptime-ottenga-un-certificato), e riavvia con `npm start`. Un `config.env` precedente a queste impostazioni non ha le loro righe: le aggiunge `npm run update`.

#### Il tuo server ACME

Con step-ca, per esempio, su una rete che internet non raggiunge:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime si connette al server ACME tramite HTTPS, quindi deve fidarsi del certificato del server: metti la radice della tua autorità di certificazione nel file indicato da `TRUSTED_CA_CERTIFICATES_FILE` (vedi [Fidarsi della tua autorità di certificazione](#fidarsi-della-tua-autorità-di-certificazione)). Senza di essa, l'ordine fallisce e lo dice. Il server ACME verifica poi il nome di `HOST` sulla porta 80 del server, oppure tramite DNS con `ACME_DNS_PROVIDER`. I browser si fidano del certificato quando i dispositivi su cui girano si fidano della tua autorità di certificazione, e anche `npm run doctor` lo verifica rispetto a quel file.

Per un server ACME che chiede un external account binding, imposta l'ID della chiave e la chiave HMAC che ti mostra, qui quelli di ZeroSSL:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime distanzia i suoi ordini per restare nei limiti di frequenza di Let's Encrypt solo quando ordina da Let's Encrypt. Un certificato che dura meno di 90 giorni, come quelli di step-ca (24 ore se non lo cambi), viene rinnovato, e segnalato da **Integrità di OneUptime** e da `npm run doctor`, nella stessa frazione della sua durata di uno da 90 giorni: quello di `HOST` viene rinnovato nel suo ultimo terzo, 8 ore prima che scada un certificato da 24 ore.

#### Dimostrare il nome di HOST tramite DNS

Con Cloudflare, crea un token API in **My Profile > API Tokens** con i permessi **Zone > Zone > Read** e **Zone > DNS > Edit** per la zona che contiene `HOST`:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

Con Amazon Route 53, indica la chiave di accesso di un utente IAM:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

Su un'istanza EC2, lascia vuota la chiave di accesso per usare invece il ruolo del profilo dell'istanza, e imposta a 2 il limite di hop dei metadati dell'istanza, così che i container li raggiungano. L'utente o il ruolo IAM ha bisogno di questi permessi:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Effect": "Allow",
      "Action": "route53:ChangeResourceRecordSets",
      "Resource": "arn:aws:route53:::hostedzone/Z0123456789ABCDEFGHIJ"
    },
    {
      "Effect": "Allow",
      "Action": ["route53:GetChange", "route53:ListHostedZonesByName"],
      "Resource": "*"
    }
  ]
}
```

OneUptime attende che Route 53 serva il record su tutti i suoi name server prima che il server ACME lo verifichi. Quando un ordine fallisce, **Integrità di OneUptime** nell'Admin Dashboard dice perché, come ha risposto il provider DNS: un token o una chiave che non accetta, un permesso mancante, o nessuna zona che contiene `HOST`. Un record che OneUptime non riesce a rimuovere dopo un ordine non fa danni: il log lo nomina, e puoi rimuoverlo a mano.

### Usare il tuo certificato

L'ingress di OneUptime serve `HOST` in HTTPS con un certificato che hai già: uno emesso dalla tua autorità di certificazione, un certificato wildcard o uno che hai acquistato. Davanti non va nessun proxy, e nulla viene ordinato a Let's Encrypt.

:::steps
#### Metti il certificato nella cartella certs

Copia il certificato, seguito dalla sua catena, e la sua chiave privata nella cartella `certs` della cartella di OneUptime, e rendi la chiave leggibile solo dal suo proprietario:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Entrambi i file sono in formato PEM. Il file del certificato inizia con `-----BEGIN CERTIFICATE-----`: prima il certificato del tuo dominio, poi i certificati delle autorità che lo hanno emesso, come li contiene `fullchain.pem`. Il file della chiave inizia con `-----BEGIN PRIVATE KEY-----`, o una riga simile, e non ha passphrase, che l'ingress non può digitare: `openssl pkey -in key.pem -out key-without-passphrase.pem` la scrive senza. Un file `.pfx` o `.p12` fornisce entrambi con `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` e `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git lascia stare i tuoi file nella cartella `certs`.

#### Indica i file in config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

Il certificato deve coprire `HOST`: il suo nome, o un wildcard come `*.example.com`. Entrambi i percorsi iniziano con `./certs/`: Docker Compose monta quella cartella, in sola lettura, nell'ingress, e nessun'altra cartella di questo server. Un `config.env` precedente a queste impostazioni non ha le righe: le aggiunge `npm run update`.

#### Riavvia con le nuove impostazioni del certificato

```bash
npm start
```

`npm start` controlla prima i file, come fa l'ingress. Si ferma quando manca un file, quando la chiave non è quella del certificato, quando il certificato non copre `HOST`, è scaduto o viene dopo la sua catena, e quando `PROVISION_SSL=true` ordinerebbe in più un altro certificato per `HOST`. Dice che cosa cambiare, e con quale certificato viene servito `HOST` quando non c'è nulla che non va. `npm run doctor` dice lo stesso.

#### Apri la tua istanza e guarda il tuo certificato

Apri `https://oneuptime.example.com`. Il browser mostra il tuo certificato.
:::

Per rinnovare il certificato, copia i nuovi file sopra quelli vecchi, con gli stessi nomi. L'ingress li rilegge ogni minuto e serve il nuovo certificato entro un minuto o due, senza riavvio. Serve solo una coppia che supera i suoi controlli: un certificato rinnovato con la vecchia chiave, per esempio, non viene servito. L'ingress tiene allora il certificato che ha e dice perché nel suo log, `docker compose logs ingress`.

**Integrità di OneUptime** nell'Admin Dashboard avvisa 14 giorni prima che scada il certificato con cui viene servito `HOST`, e invia un'email agli amministratori del server. Dice anche quando l'ingress serve invece il suo certificato temporaneo, cosa che succede quando non è mai riuscito a servire il tuo, e dove guardare.

L'[avvio rapido autonomo](#avvio-rapido-autonomo-senza-clonazione-senza-nodejs) monta allo stesso modo nel suo ingress la cartella `certs` accanto a `compose.quickstart.yml`: copia lì i file, metti le stesse righe nel suo `.env` ed esegui `docker compose -f compose.quickstart.yml up -d`. Se la cartella non c'è, Docker la crea quando l'avvio rapido parte, con root come proprietario su Linux: creala prima tu, con `mkdir certs`, per copiarci i file senza `sudo`. L'avvio rapido non ha un `npm start` che controlli i file: quando il suo ingress non li serve, `docker compose -f compose.quickstart.yml logs ingress` dice perché.

### Usare il tuo reverse proxy

Questi passi eseguono il proxy sullo stesso server di OneUptime. Se il tuo proxy gira su un'altra macchina, salta il primo passo, punta il proxy alla porta 80 di questo server e, con il firewall del tuo provider cloud, lascia che solo il proxy raggiunga le porte 80 e 443: un visitatore che raggiunge OneUptime aggirando il proxy può scegliere l'indirizzo con cui OneUptime lo conta.

:::steps
#### Sposta l'ingress dalle porte 80 e 443

Il proxy ha bisogno delle porte 80 e 443, quindi sposta l'ingress su altre porte, pubblicate solo sull'indirizzo di loopback `127.0.0.1` di questo server, così i visitatori raggiungono OneUptime soltanto attraverso il tuo proxy:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

L'ultima riga tiene anche la porta di OTLP su gRPC sull'indirizzo di loopback, dove [il tuo proxy può raggiungerla](#attraverso-il-tuo-proxy).

La sonda usa la rete dell'host e raggiunge OneUptime tramite `http://localhost`. `npm start` la sposta sulla nuova porta dell'ingress, `http://localhost:8080`, e lo dice.

#### Indica a OneUptime che è dietro un proxy

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
TRUSTED_PROXY_HOPS=2
```

`HTTP_PROTOCOL=https` fa usare HTTPS ai link che OneUptime costruisce. `TRUSTED_PROXY_HOPS=2` conta il tuo proxy e l'ingress di OneUptime, così OneUptime legge l'indirizzo reale del visitatore per le allowlist IP e i limiti di frequenza. Aggiungine uno per ogni altro proxy che aggiunge voci a `X-Forwarded-For`, come una CDN o un load balancer.

#### Riavvia OneUptime sulle nuove porte

```bash
npm start
```

`npm start` controlla OneUptime dove l'ingress ora è in ascolto, `127.0.0.1:8080`, e termina con **OneUptime is up!**

Ora solo questo server raggiunge l'ingress. L'ingress instrada le richieste in base al nome host: solo `HOST` e `localhost` raggiungono l'intera applicazione, e qualsiasi altro nome, compreso l'indirizzo `127.0.0.1`, viene trattato come dominio di una pagina di stato. Per questo il tuo proxy inoltra `HOST`, il nome chiesto dal browser, la sonda chiama `http://localhost:8080`, e il controllo con cui termina `npm start`, come `npm run doctor`, si connette a `127.0.0.1:8080` con il nome host `localhost:8080`.

#### Configura il proxy

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	reverse_proxy localhost:8080
}
```
Caddy ottiene e rinnova il certificato da solo, reindirizza HTTP su HTTPS e fa passare le connessioni WebSocket. Ricarica Caddy dopo aver modificato il file, per esempio con `sudo systemctl reload caddy`.

`config.env` mantiene le impostazioni dei passi precedenti: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` e `TRUSTED_PROXY_HOPS=2`, che conta Caddy e l'ingress. `npm run doctor -- --all` dice allora `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    listen [::]:80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl http2;
    listen [::]:443 ssl http2;
    server_name oneuptime.example.com;

    ssl_certificate     /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/oneuptime.example.com/privkey.pem;

    # The limits OneUptime's own ingress uses.
    client_max_body_size 50M;
    proxy_read_timeout 300s;
    proxy_send_timeout 300s;

    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $oneuptime_connection_upgrade;

    location / {
        proxy_pass http://127.0.0.1:8080;
    }

    # OpenTelemetry over gRPC.
    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
    }
}
```
I percorsi dei certificati sono quelli in cui Certbot mette un certificato Let's Encrypt; usa i percorsi del tuo certificato se viene da altrove. Controlla il file e ricarica Nginx con `sudo nginx -t && sudo systemctl reload nginx`.

Su Red Hat Enterprise Linux, sui sistemi che ne derivano come Rocky Linux e AlmaLinux, e su Fedora, SELinux non lascia che Nginx si connetta a OneUptime, e i visitatori ricevono **502 Bad Gateway** finché non esegui `sudo setsebool -P httpd_can_network_connect on`.

`config.env` mantiene le impostazioni dei passi precedenti: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` e `TRUSTED_PROXY_HOPS=2`, che conta Nginx e l'ingress. `npm run doctor -- --all` dice allora `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Esegui Traefik su questo server come servizio, o in un container con `network_mode: host`, così raggiunge `127.0.0.1:8080`. La sua configurazione statica indica gli entry point, un certificate resolver e un timeout di lettura più lungo, e un file di configurazione dinamica invia `HOST` a OneUptime:

```yaml title="/etc/traefik/traefik.yml"
entryPoints:
  web:
    address: ":80"
    http:
      redirections:
        entryPoint:
          to: websecure
          scheme: https
  websecure:
    address: ":443"
    transport:
      respondingTimeouts:
        readTimeout: 300s

certificatesResolvers:
  letsencrypt:
    acme:
      email: ops@example.com
      storage: /etc/traefik/acme.json
      httpChallenge:
        entryPoint: web

providers:
  file:
    directory: /etc/traefik/dynamic
```

```yaml title="/etc/traefik/dynamic/oneuptime.yml"
http:
  routers:
    oneuptime:
      rule: Host(`oneuptime.example.com`)
      entryPoints:
        - websecure
      service: oneuptime
      tls:
        certResolver: letsencrypt
  services:
    oneuptime:
      loadBalancer:
        servers:
          - url: http://127.0.0.1:8080
```
Traefik ottiene e rinnova il certificato da solo, inoltra il nome host, imposta `X-Forwarded-Proto` e `X-Forwarded-For` al posto di quelli che un visitatore invia, e fa passare le connessioni WebSocket e gli stream MCP. Da Traefik 3 in poi, termina una richiesta che non ha letto entro 60 secondi, come un caricamento lungo: `readTimeout` gli dà i 300 secondi dell'ingress di OneUptime. Non limita il corpo delle richieste, e l'ingress di OneUptime ne rifiuta uno oltre i 50 MB. Riavvia Traefik dopo aver modificato la sua configurazione statica; il file dinamico lo rilegge da solo.

Le label Docker sull'ingress di OneUptime possono prendere il posto del file dinamico. In tal caso indica Docker come provider nella configurazione statica al posto di `file`, e monta `/var/run/docker.sock` in Traefik quando è in esecuzione in un container:

```yaml title="/etc/traefik/traefik.yml"
providers:
  docker:
    exposedByDefault: false
```

Crea `docker-compose.override.yml` accanto a `docker-compose.yml`, oppure aggiungi questo a quello che hai già; `npm start` e `npm run update` lo leggono:

```yaml title="docker-compose.override.yml"
services:
  ingress:
    labels:
      - traefik.enable=true
      - traefik.http.routers.oneuptime.rule=Host(`oneuptime.example.com`)
      - traefik.http.routers.oneuptime.entrypoints=websecure
      - traefik.http.routers.oneuptime.tls.certresolver=letsencrypt
      - traefik.http.services.oneuptime.loadbalancer.server.port=7849
```

Poi esegui `npm start`. Gli entry point, il certificate resolver e il timeout di lettura restano nella configurazione statica, perché le label non possono impostarli. `7849` è la porta su cui l'ingress riceve HTTP dentro il suo container.

Con anche il proxy di Cloudflare davanti a Traefik, elenca gli indirizzi di Cloudflare sotto `forwardedHeaders.trustedIPs` dell'entry point, così che Traefik mantenga l'indirizzo del visitatore inviato da Cloudflare, e imposta `TRUSTED_PROXY_HOPS=3`: Cloudflare, Traefik e l'ingress.

`config.env` mantiene le impostazioni dei passi precedenti: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` e `TRUSTED_PROXY_HOPS=2`, che conta Traefik e l'ingress. `npm run doctor -- --all` dice allora `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy legge il certificato, seguito dalla sua catena, e la sua chiave da un unico file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Mantieni la sezione `global` di `/etc/haproxy/haproxy.cfg`, e metti queste sezioni dopo di essa, al posto del resto:

```text title="/etc/haproxy/haproxy.cfg"
defaults
    mode http
    option forwardfor
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    # WebSocket connections stay open this long while quiet.
    timeout tunnel  1h

frontend oneuptime_http
    bind :::80 v4v6
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :::443 v4v6 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
`:::443 v4v6` accetta i visitatori su IPv6 e IPv4. HAProxy inoltra il nome host così come l'ha inviato il browser, `option forwardfor` aggiunge l'indirizzo del visitatore a `X-Forwarded-For`, e `timeout tunnel` tiene aperte le connessioni WebSocket mentre sono inattive. Non limita il corpo delle richieste, e l'ingress di OneUptime ne rifiuta uno oltre i 50 MB. Controlla il file e ricarica HAProxy con `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` mantiene le impostazioni dei passi precedenti: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` e `TRUSTED_PROXY_HOPS=2`, che conta HAProxy e l'ingress. `npm run doctor -- --all` dice allora `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
Su Debian e Ubuntu, attiva i moduli di cui il sito ha bisogno:

```bash
sudo a2enmod ssl http2 proxy proxy_http headers
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com
    Protocols h2 http/1.1

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # Some page addresses hold a name with a slash in it, such as qemu%2F100.
    AllowEncodedSlashes NoDecode

    # Everything goes to OneUptime, WebSocket connections included.
    ProxyPass        / http://127.0.0.1:8080/ nocanon upgrade=websocket
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache aggiunge da solo l'indirizzo del visitatore a `X-Forwarded-For`. `upgrade=websocket` richiede Apache 2.4.47 o successivo. I percorsi dei certificati sono quelli in cui Certbot mette un certificato Let's Encrypt; usa i percorsi del tuo certificato se viene da altrove. Attiva il sito e ricarica Apache con `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

Su Red Hat Enterprise Linux, sui sistemi che ne derivano come Rocky Linux e AlmaLinux, e su Fedora, SELinux non lascia che Apache si connetta a OneUptime, e i visitatori ricevono **503 Service Unavailable** finché non esegui `sudo setsebool -P httpd_can_network_connect on`.

`config.env` mantiene le impostazioni dei passi precedenti: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` e `TRUSTED_PROXY_HOPS=2`, che conta Apache e l'ingress. `npm run doctor -- --all` dice allora `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare termina TLS al suo edge, e `cloudflared` su questo server porta ogni richiesta all'ingress, così nessuna porta di questo server deve essere aperta a internet. Crea il tunnel con `cloudflared tunnel create oneuptime`, che scrive il suo file di credenziali, e punta `HOST` al tunnel con `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Poi sposta il file di credenziali in `/etc/cloudflared`, e invia `HOST` all'ingress:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Esegui `cloudflared` su questo server come servizio, o in un container con `network_mode: host`, così raggiunge `localhost:8080`, e riavvialo dopo aver modificato il file. In un tunnel che gestisci invece dalla dashboard di Cloudflare, instrada lì `HOST` verso il servizio `http://localhost:8080`.

Cloudflare inoltra il nome host, invia `X-Forwarded-Proto`, aggiunge l'indirizzo del visitatore a `X-Forwarded-For`, e fa passare le connessioni WebSocket. Termina una richiesta con l'errore 524 quando OneUptime impiega più di 100 secondi a rispondere, mentre l'ingress di OneUptime attende 300 secondi. Accetta corpi di richiesta fino a 100 MB nei piani Free e Pro, più dei 50 MB accettati dall'ingress di OneUptime.

Cloudflare inoltra solo i nomi che serve: pagine di stato, dashboard e moduli sui loro domini raggiungono il tunnel solo come zone del tuo account Cloudflare, ciascuna instradata al tunnel con una regola propria sopra l'ultima, oppure come custom hostname di Cloudflare for SaaS.

`config.env` mantiene le impostazioni dei passi precedenti: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` e `TRUSTED_PROXY_HOPS=2`, che conta Cloudflare e l'ingress, poiché `cloudflared` non aggiunge nessun indirizzo a `X-Forwarded-For`. `npm run doctor -- --all` dice allora `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
Un Application Load Balancer termina TLS con un certificato di AWS Certificate Manager, e inoltra ogni richiesta alla porta 80 di questo server. Come per ogni proxy su un'altra macchina, salta il primo passo qui sopra: l'ingress resta sulle porte 80 e 443, e solo il security group del load balancer può raggiungerle. Configura il load balancer con:

- Un target group con il protocollo `HTTP` e la porta `80`, questo server come target, e health check sul percorso `/status/live`, a cui OneUptime risponde qualunque sia il nome host.
- Un listener per `HTTPS` sulla porta 443, con il tuo certificato, che inoltra al target group, e uno per `HTTP` sulla porta 80 che reindirizza a HTTPS.
- Un idle timeout di 300 secondi negli attributi del load balancer, al posto di 60, quanto l'ingress di OneUptime attende le sue risposte più lente.

Il load balancer inoltra il nome host, invia `X-Forwarded-Proto`, aggiunge l'indirizzo del visitatore a `X-Forwarded-For`, e fa passare le connessioni WebSocket. Non limita il corpo delle richieste, e l'ingress di OneUptime ne rifiuta uno oltre i 50 MB.

`config.env` mantiene le impostazioni del passo che indica a OneUptime che è dietro un proxy: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` e `TRUSTED_PROXY_HOPS=2`, che conta il load balancer e l'ingress. `npm run doctor -- --all` dice allora `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Ciascuno di essi invia `X-Forwarded-Proto`, che dice a OneUptime che un visitatore è arrivato in HTTPS. Anche qualsiasi altro proxy deve inviarlo, altrimenti i cookie di accesso delle pagine di stato e delle dashboard sui tuoi domini personalizzati non vengono mantenuti su HTTPS.

#### Apri la tua istanza tramite il proxy

Apri `https://oneuptime.example.com`. Dovresti vedere la pagina di accesso di OneUptime, servita con il certificato del tuo proxy.
:::

> [!NOTE]
> Anche OpenTelemetry raggiunge OneUptime attraverso il tuo proxy: su HTTP a `/otlp`, e su gRPC, come spiega [Attraverso il tuo proxy](#attraverso-il-tuo-proxy).

### Far passare le sonde, gli agenti e la CLI attraverso un firewall

Un firewall per applicazioni web davanti a OneUptime, come quello di Cloudflare o AWS WAF, può respingere le richieste che non arrivano da un browser. I programmi di OneUptime dicono il proprio nome nell'intestazione `User-Agent` di ogni richiesta, quindi puoi scrivere una regola che li lasci passare:

| Programma | `User-Agent` |
| --- | --- |
| [Sonde](/docs/probe/custom-probe) | `OneUptime-Probe/19.0.0` |
| Agenti sui tuoi [server](/docs/monitor/server-monitor), [host Docker](/docs/telemetry/docker-host) e [cluster Kubernetes](/docs/telemetry/kubernetes-agent) | `OneUptime-Agent/19.0.0` |
| L'agente IA per Kubernetes | `oneuptime-kubernetes-ai-agent/19.0.0` |
| Gli altri [agenti IA per l'infrastruttura](/docs/ai/infrastructure-ai-agents) | `oneuptime-resource-ai-agent/19.0.0` |
| [Runners](/docs/runbooks/agents) | `OneUptime-Runner/19.0.0` |
| La [CLI](/docs/cli/index) | `OneUptime-CLI/19.0.0` |
| Il [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) | `OneUptime-SipVoiceGateway/19.0.0` |
| `npm run doctor`, `oneuptime backup-check-in` | `OneUptime/19.0.0` |

Confronta ogni nome fino alla barra: la versione che la segue cambia a ogni rilascio. Chiunque può inviare questi nomi, quindi fai saltare alla regola solo i controlli su bot e browser; la chiave di ogni programma la controlla OneUptime stesso. Gli OpenTelemetry Collector e gli SDK inviano nomi propri, e ciò che una sonda [inoltra per altri sistemi](/docs/probe/incoming-request-ingress) mantiene lo `User-Agent` del mittente.

### Domini personalizzati dietro il tuo proxy

Anche pagine di stato, dashboard e moduli sui loro domini raggiungono OneUptime attraverso il tuo proxy, quindi il proxy deve servire ciascuno di quei domini in HTTPS. Due configurazioni lo fanno senza modifiche al proxy quando qualcuno aggiunge un dominio, e solo per un dominio di cui OneUptime ha verificato il record CNAME:

| | Caddy ordina i certificati | HAProxy passa i domini a OneUptime |
| --- | --- | --- |
| **Chi ordina il certificato di un dominio** | Caddy, la prima volta che qualcuno apre il dominio | OneUptime, a Let's Encrypt, una volta verificato il dominio |
| **Il certificato di HOST** | Quello di Caddy | Quello del tuo proxy |
| **Impostazioni** | Quelle dei passi precedenti | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx non fa né l'una né l'altra cosa: non ordina certificati, e mentre termina TLS per `HOST` non può anche passare interi gli altri nomi e continuare a indicare ogni visitatore a OneUptime. Dietro Nginx, carica un certificato per ogni dominio in **Altri campi** del dominio, oppure metti invece Caddy o HAProxy davanti a OneUptime.

#### Lasciare che Caddy ordini i certificati

Prima di ordinare un certificato per un nome per cui non ne ha, Caddy chiede a OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` risponde `200` per il dominio di una pagina di stato, di una dashboard o di un modulo di cui OneUptime ha verificato il record CNAME, e `404` per qualsiasi altro nome, così nessuno può far ordinare a Caddy certificati per nomi propri. Sostituisci il Caddyfile dei passi precedenti con:

```text title="Caddyfile"
{
	on_demand_tls {
		ask http://localhost:8080/status-page-api/custom-domain-allowed
	}
}

oneuptime.example.com {
	reverse_proxy localhost:8080
}

https:// {
	tls {
		on_demand
	}
	reverse_proxy localhost:8080
}
```

Ricarica Caddy, per esempio con `sudo systemctl reload caddy`. `config.env` mantiene le impostazioni dei passi precedenti, `TRUSTED_PROXY_HOPS=2` compreso: Caddy sostituisce qualsiasi `X-Forwarded-For` inviato da un visitatore con l'indirizzo che vede.

La prima visita a un dominio appena verificato attende qualche secondo mentre Caddy ordina il suo certificato. Un dominio verificato nell'ultimo minuto può rispondere `404` finché il minuto non è passato, perché OneUptime conserva ogni risposta per un minuto. Caddy inoltra ogni nome così come l'ha inviato il browser, così OneUptime serve la pagina di stato, la dashboard o il modulo di quel dominio.

#### Passare i domini a OneUptime con HAProxy

Qui HAProxy termina TLS per `HOST` con il proprio certificato, e passa interi tutti gli altri nomi all'ingress di OneUptime, che ordina il certificato di ogni dominio a Let's Encrypt e lo serve, come fa senza proxy davanti. Una connessione passata intera non ha un `X-Forwarded-For` a cui il proxy possa aggiungere il visitatore, quindi HAProxy indica invece ogni visitatore con il protocollo PROXY, su ogni connessione che apre verso l'ingress, compresa quella di `HOST`. L'ingress aggiunge allora l'unica voce di `X-Forwarded-For` che OneUptime conta, quindi `TRUSTED_PROXY_HOPS` torna a `1`.

L'ingress vede arrivare le connessioni di HAProxy dal gateway della rete Docker di OneUptime. Stampa il suo indirizzo:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Mettilo in `config.env`, al posto di `172.18.0.1`, accanto alle impostazioni dei passi precedenti:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy legge il certificato di `HOST`, seguito dalla sua catena, e la sua chiave da un unico file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :::80 v4v6
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :::443 v4v6
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host abns@oneuptime_host send-proxy-v2

frontend oneuptime_host
    bind abns@oneuptime_host accept-proxy ssl crt /etc/haproxy/certs/oneuptime.example.com.pem alpn h2,http/1.1
    mode http
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime_ingress_http

backend oneuptime_ingress_http
    mode http
    server ingress 127.0.0.1:8080 send-proxy-v2

backend oneuptime_ingress_tls
    mode tcp
    server ingress 127.0.0.1:8443 send-proxy-v2
```

Controlla il file e ricarica HAProxy con `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, poi esegui `npm start`. L'ingress accetta ora sulle porte 8080 e 8443 solo connessioni che si aprono con il protocollo PROXY, e `npm start`, `npm run doctor` e la sonda inclusa lo raggiungono invece su `127.0.0.1:7848` (vedi [Dietro un load balancer che invia il protocollo PROXY](#dietro-un-load-balancer-che-invia-il-protocollo-proxy)).

`npm run doctor -- --all` dice allora `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` Un dominio personalizzato viene servito con il proprio certificato Let's Encrypt entro 15 minuti dalla verifica: la sua colonna Stato dice quando.

## Inviare OTLP su gRPC

L'ingress accetta OTLP su gRPC senza TLS sulla porta 4317 del server, quella predefinita di OpenTelemetry, dove `ONEUPTIME_OTLP_GRPC_PORT` in `config.env` la pubblica. Punta un exporter a `oneuptime.example.com:4317` con TLS disattivato, e invia la tua chiave di acquisizione nell'intestazione `x-oneuptime-token`. In un OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Senza TLS, chiunque sulla rete tra l'exporter e OneUptime può leggere la chiave di acquisizione e la telemetria, quindi usa la porta 4317 su una rete di cui ti fidi. Su internet, invia gRPC su TLS: alla porta 443 quando OneUptime serve da sé il suo indirizzo in HTTPS, con un certificato Let's Encrypt (`PROVISION_SSL=true`) o [il tuo](#usare-il-tuo-certificato) (`SSL_CERTIFICATE_FILE`), oppure attraverso il tuo proxy.

### Attraverso il tuo proxy

Il tuo proxy termina TLS, quindi gli exporter inviano a `oneuptime.example.com:443` su TLS, senza `insecure: true`. Configurati come mostra [Usare il tuo reverse proxy](#usare-il-tuo-reverse-proxy), Caddy, Traefik, HAProxy e Apache inoltrano gRPC insieme a tutto il resto. Nginx per impostazione predefinita non inoltra i trailer, e in essi gRPC dice se OneUptime ha accettato la telemetria, quindi la sua configurazione invia gRPC alla porta 4317, come HTTP/2 senza TLS.

Qualsiasi altro proxy deve accettare HTTP/2 dagli exporter, e poi inoltrare i trailer oppure inviare anch'esso alla porta 4317 i percorsi che iniziano con `/opentelemetry.proto.collector.`. Con il proxy su un'altra macchina, è la porta 4317 di questo server invece di `127.0.0.1:4317`: lascia che solo il proxy la raggiunga.

### Chiudi la porta

Lascia vuota l'impostazione in `config.env`, ed esegui `npm start`:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP su HTTP continua a funzionare su `ONEUPTIME_HTTP_PORT`. Un `config.env` precedente a questa impostazione non ha una riga per essa, quindi la porta resta chiusa finché `npm run update` non aggiunge la riga. `NGINX_HTTP2=off` disattiva gRPC anche su questa porta.

`npm run doctor` invia alla porta una chiamata senza chiave, come farebbe un exporter, e dice se OneUptime risponde.

## Indirizzi dei visitatori

OneUptime conta ogni visitatore in base all'indirizzo da cui si collega: i limiti di accesso, gli altri limiti per indirizzo e le allowlist IP delle pagine di stato e delle dashboard lo leggono tutti. Tre configurazioni richiedono un'impostazione perché quell'indirizzo sia proprio quello del visitatore:

| Configurazione | Impostazione |
| --- | --- |
| Le persone raggiungono OneUptime via IPv6, ad esempio tramite un record `AAAA` | IPv6 sulla rete di OneUptime, in `docker-compose.override.yml` |
| Il tuo reverse proxy sta davanti a OneUptime | `TRUSTED_PROXY_HOPS=2`, con l'ingress pubblicato su `127.0.0.1` (vedi [Usare il tuo reverse proxy](#usare-il-tuo-reverse-proxy)) |
| Un load balancer che termina da sé ogni connessione sta davanti a OneUptime: quello di DigitalOcean, quello di Hetzner, un Linode NodeBalancer, un AWS Classic Load Balancer, HAProxy | `INGRESS_PROXY_PROTOCOL=true`, con gli indirizzi del load balancer (vedi [Dietro un load balancer che invia il protocollo PROXY](#dietro-un-load-balancer-che-invia-il-protocollo-proxy)) |

Senza IPv6 sulla rete di OneUptime, Docker passa a OneUptime ogni visitatore che arriva via IPv6 da un indirizzo proprio, e OneUptime li conta tutti come un solo visitatore: gli accessi non riusciti di una persona possono bloccare le altre. Attivare IPv6 richiede Docker Engine 27 o successivo (`docker version` mostra la tua).

:::steps
### Attiva IPv6

Crea `docker-compose.override.yml` accanto a `docker-compose.yml`, oppure aggiungi questo a quello che hai già; `npm start` e `npm run update` lo leggono:

```yaml title="docker-compose.override.yml"
networks:
  oneuptime:
    enable_ipv6: true
```

### Riavvia OneUptime

```bash
npm stop
npm start
```

OneUptime si ferma e riparte con IPv6 sulla sua rete. I tuoi dati restano. Docker non può rimuovere una rete a cui è ancora collegato un tuo container, come un reverse proxy: scollegalo prima dalla rete di OneUptime e ricollegalo dopo. Se `npm start` si ferma con `has active endpoints`, scollegalo ed esegui di nuovo `npm stop` e `npm start`.

### Controlla la rete

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect | grep EnableIPv6
```

Stampa `"EnableIPv6": true,`.
:::

### Dietro un load balancer che invia il protocollo PROXY

Un load balancer che termina da sé ogni connessione inoltra ogni visitatore a OneUptime dal proprio indirizzo, quindi OneUptime li conta tutti come un unico visitatore. La maggior parte di questi load balancer può inviare il protocollo PROXY, che indica il visitatore all'inizio di ogni connessione: nelle impostazioni del load balancer di DigitalOcean e di Hetzner è un interruttore chiamato **Proxy Protocol**, e su un Linode NodeBalancer è il **Proxy Protocol** della configurazione di ogni porta.

Attivalo sul load balancer e in `config.env` nello stesso momento. Quando è attivo, l'ingress accetta solo le connessioni che si aprono con il protocollo PROXY dove `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` e `ONEUPTIME_OTLP_GRPC_PORT` lo pubblicano, e scarta tutte le altre:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` sono gli indirizzi da cui il load balancer si collega a questo server, separati da virgole: l'intervallo della sua rete privata, o i suoi indirizzi. OneUptime prende l'indirizzo del visitatore dal protocollo PROXY solo sulle connessioni da quegli indirizzi, e una connessione da qualsiasi altro punto mantiene il proprio. Poi esegui `npm start`, che si ferma se l'interruttore è attivo senza un indirizzo.

Non lasciare che nient'altro oltre al load balancer raggiunga quelle porte, con il firewall del tuo provider cloud: chi le raggiunge da un indirizzo di cui ti fidi può dichiarare come proprio qualsiasi indirizzo.

Le richieste di questo server stesso, dalle sonde incluse, dal controllo con cui termina `npm start` e da `npm run doctor`, vanno a `127.0.0.1:7848`, dove l'ingress le accetta senza il protocollo PROXY mentre è attivo; `npm start` punta lì le sonde, e lo dice. Mantieni `TRUSTED_PROXY_HOPS` com'è: un load balancer che invia il protocollo PROXY non aggiunge alcun `X-Forwarded-For`.

L'[avvio rapido autonomo](#avvio-rapido-autonomo-senza-clonazione-senza-nodejs) accetta entrambe le impostazioni nel suo `.env`. La sua sonda raggiunge l'ingress con il suo nome sulla rete propria dell'avvio rapido, quindi puntala anche lì alla porta che accetta le richieste senza il protocollo PROXY, con `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` nello stesso `.env`: altrimenti risulta Disconnesso e non esegue alcun monitor.

Per disattivarlo, svuota `INGRESS_PROXY_PROTOCOL` in `config.env`, disattivalo sul load balancer ed esegui `npm start`.

Quando più persone accedono da uno stesso indirizzo di rete privata, la pagina **Integrità di OneUptime** dell'Admin Dashboard lo segnala, con l'impostazione che lo cambia.

## Dietro un proxy in uscita

Quando questo server raggiunge internet solo attraverso un proxy, tre parti di OneUptime ne hanno bisogno. Ognuna lo prende da un posto suo:

| Cosa raggiunge internet | Dove si imposta il suo proxy |
| --- | --- |
| L'app e il Runner globale di OneUptime, e il worker, il worker critico e il telemetry writer dell'overlay di scala: provider di email e SMS, Slack, Microsoft Teams, webhook, provider LLM e Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` e `NO_PROXY` in `config.env` |
| La sonda, per i siti che monitora | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` e `GLOBAL_PROBE_1_NO_PROXY` in `config.env` |
| Docker, quando scarica le immagini di OneUptime | Il proxy del daemon Docker stesso |

Prima di scaricare qualsiasi cosa, `npm start` avvisa quando è impostato un proxy ma il daemon Docker non ne ha uno, e quando la tua shell ha un proxy che `config.env` non indica.

:::steps
### Imposta il proxy in config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

Un nome utente e una password vanno nell'URL, codificati in percentuale: `http://user:p%40ss@proxy.corp.example:3128` per la password `p@ss`. Indica il proxy con un indirizzo che i container raggiungono. Dentro un container, `127.0.0.1` e `localhost` sono il container stesso, non questo server.

I servizi di OneUptime stessi vengono sempre raggiunti direttamente. `NO_PROXY` indica gli altri host da raggiungere direttamente, separati da virgole: un nome, un suffisso come `.corp.example`, o un intervallo come `10.0.0.0/8`. Un `config.env` precedente a queste righe non le ha: `npm run update` le aggiunge.

### Dai il proxy al daemon Docker

Su Linux, apri un drop-in per il servizio di Docker:

```bash
sudo systemctl edit docker
```

Aggiungi queste righe e salva:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Riavvia Docker. I container di OneUptime si fermano mentre si riavvia:

```bash
sudo systemctl restart docker
```

`docker info` ora mostra il proxy come `HTTP Proxy` e `HTTPS Proxy`. Su Docker Desktop, impostalo invece nelle impostazioni di Docker Desktop stesso, in Resources, poi Proxies.

### Avvia OneUptime con il proxy

```bash
npm start
```

I container vengono creati di nuovo con il proxy. `docker compose restart` non rilegge `config.env`.
:::

Per vedere cosa usa il server, apri il Pacchetto di supporto nell'Admin Dashboard. Il suo `outboundProxy` indica il proxy per host e porta, mai il suo nome utente o la password, ed elenca gli host raggiunti direttamente qualunque cosa dica `NO_PROXY`. Vedi [Accesso alla rete privata](/docs/self-hosted/private-network-access#dietro-un-proxy-in-uscita) per sapere quali connessioni usano il proxy.

## Fidarsi della tua autorità di certificazione

OneUptime si fida delle autorità di certificazione pubbliche. Un server il cui certificato è firmato dalla tua autorità di certificazione viene rifiutato finché OneUptime non si fida anche di quell'autorità: un relay SMTP, un provider SSO, un webhook, un sito che monitori, o un proxy che ispeziona TLS. Una sola impostazione fa sì che ogni parte di OneUptime se ne fidi.

:::steps
### Metti i certificati sul server

Copia il certificato della tua autorità di certificazione nella cartella `certs` della cartella di OneUptime, e lascia che ogni utente del server possa leggerlo:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

Il file è in formato PEM: inizia con `-----BEGIN CERTIFICATE-----`. Per fidarti di più autorità, metti i loro certificati uno dopo l'altro nel file. Un certificato in formato DER si converte con `openssl x509 -inform der -in ca.crt -out ca.pem`. Git lascia stare i tuoi file nella cartella `certs`.

### Indica il file in config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

Un percorso che non inizia con `/` viene letto dalla cartella di OneUptime. Un `config.env` precedente a questa impostazione non ha la riga: `npm run update` la aggiunge.

### Avvia OneUptime con la tua autorità di certificazione

```bash
npm start
```

`npm start` controlla prima il file. Si ferma quando il file manca o non contiene alcun certificato, e dice di quante autorità di certificazione si fida OneUptime.
:::

Docker Compose monta il file, in sola lettura, nell'app, nell'ingress, nelle sonde e nel Runner globale, e nel worker, nel worker critico e nel telemetry writer dell'overlay di scala. Ognuno di essi se ne fida oltre che delle autorità di certificazione pubbliche: per le email, il single sign-on, i webhook, i provider LLM, Let's Encrypt o [un tuo server ACME](#ordinare-i-certificati-da-un-altro-server-acme-o-tramite-dns), e ogni monitor. All'avvio, le sonde lo passano anche ai browser dei monitor sintetici. L'[avvio rapido autonomo](#avvio-rapido-autonomo-senza-clonazione-senza-nodejs) lo monta allo stesso modo nella sua app, nel suo ingress, nella sua sonda, nel suo Runner globale e nel suo doctor: indicalo nel suo `.env`, a partire dalla cartella in cui si trova `compose.quickstart.yml`, come `TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem`, poi esegui `docker compose -f compose.quickstart.yml up -d`. Non ha un `npm start` che controlli il file: quando il file non c'è, l'avvio si ferma prima di sostituire qualsiasi container.

Ogni container legge il file all'avvio. Dopo aver cambiato ciò che il file contiene, riavvia OneUptime:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` e `NODE_TLS_REJECT_UNAUTHORIZED` in `config.env` non raggiungono alcun container, quindi non cambiano nulla: `npm run doctor` lo dice quando li trova. Non disattivare i controlli dei certificati per raggiungere un server del genere. Chiunque sulla rete potrebbe allora leggere e modificare ciò che OneUptime invia.

`TWILIO_CA_BUNDLE`, quando è impostato, indica le sole autorità di certificazione di cui si fidano le richieste di OneUptime a Twilio: non quelle pubbliche, e non la tua. Lascialo vuoto, e quelle richieste si fidano di entrambe.

**Integrità di OneUptime** nell'Admin Dashboard avvisa 30 giorni prima che una delle tue autorità di certificazione scada, e dice quando una è scaduta o il file non si può leggere. Il Pacchetto di supporto le elenca in `trustedCaCertificates`: il nome, l'emittente, la data di scadenza e l'impronta di ciascuna, mai il file stesso.

## Checklist per la produzione

Docker Compose esegue una sola copia di ogni servizio su un unico server, il che si adatta a team piccoli e homelab. Prima di affidartici, ripassa questa lista.

| Ambito | Cosa fare |
| --- | --- |
| **Secret** | Nessun valore in `config.env` è ancora un segnaposto `please-change-this-to-random-value`. Vedi [Genera secret casuali](#genera-secret-casuali), e [Cambia la password del database](#cambia-la-password-del-database) per un'installazione avviata con il segnaposto in `DATABASE_PASSWORD`. Solo tu puoi leggere `config.env`: `npm run doctor` dice quando altri utenti del server possono farlo, e `npm run doctor -- --fix` lo corregge. Vedi [Tenere i segreti nel tuo archivio dei segreti](/docs/self-hosted/hardening#tenere-i-segreti-nel-tuo-archivio-dei-segreti). |
| **HTTPS** | OneUptime si raggiunge in HTTPS e `HTTP_PROTOCOL=https` è impostato. Vedi [Configurare HTTPS](#configurare-https). |
| **Registrazioni** | Quando il tuo team ha i suoi account, disattiva **Consenti la registrazione** in **Impostazioni > Autenticazione** nell'Admin Dashboard. |
| **Link di accesso** | La pagina di accesso propone di inviare via e-mail un link che fa accedere la persona, e per questo serve un server di posta. Se non lo vuoi, disattiva **Consenti l'accesso con un link inviato via e-mail** in **Impostazioni > Autenticazione** nell'Admin Dashboard. Vedi [Accedere con un link inviato via e-mail](/docs/introduction/your-account#accedere-con-un-link-inviato-via-e-mail). |
| **Firewall** | Solo le porte 80 e 443 (e SSH) sono aperte verso Internet. OneUptime pubblica la porta 5400 di PostgreSQL solo su `127.0.0.1`. Chiudi ogni altra porta che pubblichi con il firewall del tuo provider cloud: le regole di `ufw` non si applicano alle porte che Docker pubblica. |
| **Avvio al boot** | Docker si avvia a ogni boot, così OneUptime torna attivo dopo un riavvio. Su un server con systemd, `systemctl is-enabled docker` stampa `enabled`; se non lo fa, esegui `sudo systemctl enable docker`. Il programma di installazione lo attiva, e `npm start` e `npm run doctor` dicono quando è disattivato. |
| **Indirizzi dei visitatori** | La pagina **Integrità di OneUptime** dell'Admin Dashboard non segnala che più persone accedono da uno stesso indirizzo. Vedi [Indirizzi dei visitatori](#indirizzi-dei-visitatori). |
| **Backup** | PostgreSQL viene salvato ogni giorno e le copie lasciano il server. Vedi [Backup e ripristino](#backup-e-ripristino). Un ripristino è stato provato: vedi [Ripristino di emergenza](/docs/installation/disaster-recovery#provare-un-ripristino). |
| **E-mail** | Un server di posta è configurato in **Impostazioni > Notifiche > E-mail** nell'Admin Dashboard, così OneUptime può inviare inviti e notifiche. Vedi [SMTP](/docs/emails/smtp). |
| **Disco** | Lo spazio libero è tenuto d'occhio. ClickHouse cresce con la telemetria che conservi (vedi [Dimensionamento e pianificazione della capacità](/docs/installation/sizing)); il log di ogni container è limitato a 50 MB (3 file ruotati). La cartella dei dati di Docker è su un disco con spazio per crescere: vedi [Mettere i dati di OneUptime su un disco dedicato](#mettere-i-dati-di-oneuptime-su-un-disco-dedicato). |
| **Aggiornamenti** | OneUptime viene aggiornato almeno una volta alla settimana. Le release escono spesso. Vedi [Aggiornare OneUptime](#aggiornare-oneuptime). |
| **Sorveglianza esterna** | Qualcuno fuori da OneUptime viene a sapere quando si ferma. Vedi [Sorvegliare OneUptime dall'esterno](#sorvegliare-oneuptime-dallesterno). |
| **Metriche proprie** | OneUptime invia le proprie metriche, tracce e log a qualcosa fuori da esso che avvisa in base a quelli. Vedi [Monitorare OneUptime](/docs/self-hosted/monitor-oneuptime). |
| **Alta disponibilità** | Se ti serve, passa al [chart Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) su Kubernetes. Vedi [Trasferire OneUptime](/docs/installation/move). |

### Cambia la password del database

PostgreSQL mantiene la password con cui è stato creato, quindi cambiare solo `DATABASE_PASSWORD` in `config.env` lascia OneUptime fuori dal suo database. Per dare una password propria a un'installazione avviata con il segnaposto, cambiala in PostgreSQL e in `config.env` insieme, poi avvia di nuovo OneUptime:

```bash
NEW_PASSWORD=$(openssl rand -hex 32) &&
  echo "ALTER USER CURRENT_USER PASSWORD '$NEW_PASSWORD';" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -v ON_ERROR_STOP=1 -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"' &&
  sed -i "s/^DATABASE_PASSWORD=.*/DATABASE_PASSWORD=$NEW_PASSWORD/" config.env
npm start
```

Se hai impostato `DATABASE_BACKUP_PASSWORD` e `DATABASE_RESTORE_PASSWORD`, dai anche a loro il nuovo valore.

## Backup e ripristino

PostgreSQL contiene tutto ciò che configuri: monitor, incidenti, pagine di stato, utenti. `npm run backup` lo esporta in un file nella cartella `Backups`, e `npm start` lo pianifica ogni notte. La Enterprise Edition può anche fare il backup di PostgreSQL e ClickHouse a orari pianificati, su uno storage di tua proprietà, dall'Admin Dashboard: vedi [Backup](/docs/installation/backups). [Ripristino di emergenza](/docs/installation/disaster-recovery) dice quanto può perdere ciascun modo di fare il backup, e come provare un ripristino.

:::steps
### Dai allo script di backup la password del database

Lascia vuoto `DATABASE_BACKUP_PASSWORD` in `config.env` per riutilizzare automaticamente `DATABASE_PASSWORD` (oppure imposta una password dedicata se PostgreSQL è esterno).

### Esegui il backup

```bash
npm run backup
```

Esegue Docker direttamente senza `sudo` e scrive `Backups/db-<date>T<time>Z-v<version>.backup`, con il nome dell'ora in cui è partito, in UTC, e della versione di OneUptime che l'ha creato. Dopo un backup riuscito elimina quelli creati più di `BACKUP_KEEP_DAYS` giorni prima (14 per impostazione predefinita; 0 li conserva tutti), e si rifiuta di partire quando la cartella ha meno spazio della dimensione dell'ultimo backup più un quinto, invece di riempire il disco su cui vive il database. Fai il backup di `config.env` (soprattutto di `ENCRYPTION_SECRET`, o del file indicato da `ENCRYPTION_SECRET_FILE`) separatamente. Eseguilo come l'utente proprietario di `config.env`, o come root: nessun altro può leggere un `config.env` privato.

Ogni esecuzione dice a OneUptime com'è andata, così Configurazione del server, nell'Admin Dashboard, mostra quando è terminato l'ultimo backup, e lo segnala quando un backup è fallito o l'ultimo ha più di una settimana. Un'esecuzione il cui dump è fallito lo dice e termina con un errore, così un job cron se ne accorge.

Un backup che fallisce, o nessun backup in una settimana, è qualcosa da sistemare in Integrità di OneUptime, e gli amministratori principali vengono avvisati dalle loro [Notifiche di interruzione](/docs/emails/email-providers#essere-avvisati-quando-lemail-o-le-sonde-si-fermano), e ancora una volta quando i backup tornano a funzionare.

### Controlla il backup notturno

`npm start` pianifica `npm run backup` ogni giorno alle 03:00, ora di questo server: con un timer systemd, `oneuptime-backup.timer`, quando viene eseguito come root, altrimenti in `/etc/cron.d/oneuptime-backup`, altrimenti nel tuo crontab. Ogni esecuzione pianificata scrive ciò che ha fatto in `Backups/backup.log`, e lascia 2 GB liberi sul disco oltre al suo dump (un decimo di un disco più piccolo di 20 GB): quando c'è meno spazio, non crea alcun dump, e Configurazione del server dice che il backup è fallito per mancanza di spazio su disco. Dove è un timer systemd, questo comando dice quando verrà eseguito la prossima volta:

```bash
systemctl list-timers oneuptime-backup.timer
```

In un crontab, `crontab -l` lo mostra. Per fare il backup a un'altra ora, imposta `BACKUP_AT` in `config.env` (come `BACKUP_AT=01:30`) ed esegui `npm start`. Per disattivare la pianificazione, imposta `BACKUP_SCHEDULE=off` ed esegui `npm start`. `npm run doctor` dice quando la pianificazione manca o non è aggiornata, e `npm run doctor -- --fix` la ripristina. `npm start` non pianifica nulla finché sono attivi i backup pianificati della Enterprise Edition, o finché un tuo job cron esegue `npm run backup`. `backup.sh` e `restore.sh` vengono eseguiti dalla propria cartella, quindi `bash /opt/oneuptime/backup.sh` funziona da qualsiasi cartella.

### Controlla che un backup si ripristini

Un backup scritto non è ancora un backup che si ripristina. Per controllarne uno, esegui:

```bash
npm run backup -- --verify
```

Dopo il backup, ripristina il dump in un PostgreSQL temporaneo in Docker, con `pg_restore --exit-on-error`, ne conta i progetti, e rimuove il PostgreSQL temporaneo. Non cambia nulla di ciò che OneUptime usa. Quando il dump non si ripristina, l'esecuzione dice perché e termina con un errore, e il dump viene conservato. Imposta `BACKUP_VERIFY=weekly` in `config.env`, e il backup notturno controlla il suo dump una volta alla settimana, e ogni notte dopo un controllo non superato.

Il controllo richiede spazio libero su disco dove Docker tiene i suoi dati, per una seconda copia del database. Quando non ce n'è abbastanza, o Docker non riesce ad avviare il PostgreSQL temporaneo, il controllo non viene eseguito: l'esecuzione dice perché e termina con un errore, e il backup viene conservato. Ogni controllo dice a OneUptime com'è andato, così Configurazione del server mostra quando un backup è stato ripristinato l'ultima volta e quanto è durato il ripristino. Con `BACKUP_VERIFY=weekly` e nessun controllo superato in 30 giorni, Configurazione del server dice che non è dimostrato che i backup si possano ripristinare.

### Copia i backup fuori dal server

Un backup sullo stesso disco del database non sopravvive alla perdita di quel disco.

Imposta `BACKUP_OFFSITE_DESTINATION` in `config.env`, e `npm run backup` vi copia ogni backup che crea, controlla che la copia abbia la dimensione del backup, ed elimina le copie lì create più di `BACKUP_KEEP_DAYS` giorni prima, mai quella appena creata. Copia con rclone, nell'immagine Docker `rclone/rclone`, quindi non c'è nulla da installare. Lasciata vuota, come viene fornita, i backup restano solo su questo server. `BACKUP_OFFSITE_DESTINATION` è uno di questi:

- `s3://my-bucket/oneuptime`: una cartella in un bucket Amazon S3. Metti la regione del bucket in `BACKUP_OFFSITE_REGION` (`us-east-1` se vuota), e una chiave di accesso in `BACKUP_OFFSITE_ACCESS_KEY_ID` e `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, oppure nessuna delle due su un server il cui ruolo d'istanza può usare il bucket.
- Lo stesso in uno storage che parla S3, come MinIO, Cloudflare R2, Backblaze B2 o Wasabi, con il suo indirizzo in `BACKUP_OFFSITE_ENDPOINT`, come `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: una cartella su un server che raggiungi via SSH. Il percorso parte dalla radice di quel server, quindi `sftp://backup@nas.example.com/~/oneuptime` è una cartella nella home di `backup`, e `nas.example.com:2222` si collega alla porta 2222. Accede con la chiave privata indicata da `BACKUP_OFFSITE_SSH_KEY`, altrimenti `~/.ssh/id_ed25519`, `id_ecdsa` o `id_rsa`, e solo a un server la cui chiave è in `~/.ssh/known_hosts`: collegati una volta con `ssh` per metterla lì. Questi sono i file dell'utente che esegue il backup; il backup notturno viene eseguito come l'utente che ha eseguito `npm start`.
- `/mnt/nas/oneuptime`: una cartella su questo server, come una condivisione di rete montata lì.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

La chiave, o l'account SSH, deve poter scrivere, leggere, elencare ed eliminare file lì. `npm run doctor` fa ciascuna di queste operazioni con un file di prova, e dice quale è fallita, così un errore emerge prima del backup della notte. Le chiavi e la passphrase non vengono mai mostrate, né scritte in `Backups/backup.log`. L'esportazione di ClickHouse che scrive `--with-clickhouse`, descritta più sotto, viene copiata con il suo dump: si controlla che ciascuno dei suoi file abbia là la sua dimensione di qui, e viene eliminata là insieme al dump. Un backup nativo di ClickHouse su `File(...)` non viene copiato: resta nel volume `oneuptime_clickhouse`, su questo server. Per averlo anche fuori dal server, scrivilo su `S3(...)`, oppure usa `--with-clickhouse`.

Quando una copia fallisce, il backup resta nella cartella `Backups`, l'esecuzione dice perché e termina con un errore, e Configurazione del server mostra il backup come in errore: dice che l'ultimo backup non è stato copiato fuori dal server. Altrimenti Configurazione del server dice se l'ultimo backup è stato copiato fuori dal server o si trova solo su questo server. Un'esportazione di ClickHouse non copiata per intero è anch'essa una copia fallita, e ciò che ne è stato copiato viene eliminato là. Quando la parte ClickHouse è un backup nativo su `File(...)`, Configurazione del server dice che il backup è stato copiato fuori dal server, tranne la sua parte ClickHouse.

Per copiare anche `config.env`, con l'`ENCRYPTION_SECRET` che serve a un ripristino, imposta `BACKUP_OFFSITE_INCLUDE_CONFIG=true` e una passphrase lunga in `BACKUP_OFFSITE_PASSPHRASE`. Accanto a ogni backup, `config.env` viene copiato cifrato con quella passphrase, come `config-<date>T<time>Z-v<version>.env.enc`. Per leggerlo, con OpenSSL 1.1.1 o successivo, che chiede la passphrase:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Conserva la passphrase in un posto diverso da questo server, come un gestore di password: senza di essa, la copia di `config.env` non si può leggere.
:::

Solo il server stesso raggiunge PostgreSQL: risponde sulla porta 5400 di `127.0.0.1`. Per farne il backup da un'altra macchina, apri un tunnel SSH da quella macchina, poi connettiti alla sua porta 5400:

```bash
ssh -N -L 5400:127.0.0.1:5400 you@oneuptime.example.com
```

:::details Pubblica PostgreSQL su un indirizzo di una rete privata
Se uno strumento della tua rete privata deve raggiungere PostgreSQL senza tunnel, pubblicalo anche sull'indirizzo del server in quella rete, su una porta a sé. Crea `docker-compose.override.yml` accanto a `docker-compose.yml`; `npm start` e `npm run update` lo leggono:

```yaml title="docker-compose.override.yml"
services:
  postgres:
    ports:
      - "10.0.0.5:5401:5432"
```

Metti l'indirizzo privato del server stesso al posto di `10.0.0.5`, mai uno pubblico, e prima dai a PostgreSQL una password propria (vedi [Cambia la password del database](#cambia-la-password-del-database)). Poi esegui `npm start`, e PostgreSQL risponderà anche sulla porta 5401 di quell'indirizzo.
:::

ClickHouse conserva la tua telemetria nel volume Docker `oneuptime_clickhouse`. Per eseguire il backup di ClickHouse insieme a PostgreSQL:

- **Istanze piccole**: passa `--with-clickhouse` (`npm run backup -- --with-clickhouse`, oppure imposta `BACKUP_CLICKHOUSE=true` in `config.env`) per esportare ogni tabella ClickHouse in `Backups/clickhouse-<date>T<time>Z-v<version>/`.
- **Grandi volumi di telemetria (`BACKUP DATABASE` nativo)**: imposta `CLICKHOUSE_BACKUP_DESTINATION` in `config.env` sul luogo in cui ClickHouse scrive il backup, ed esegui `npm run backup -- --clickhouse-native-backup` (oppure imposta `CLICKHOUSE_NATIVE_BACKUP=true`). `File('clickhouse-{BACKUP}/')` lo tiene nel volume `oneuptime_clickhouse`, senza nulla da configurare; `S3('https://my-bucket.s3.amazonaws.com/oneuptime/clickhouse-{BACKUP}', 'ACCESS_KEY', 'SECRET_KEY')` lo tiene fuori dal server. ClickHouse lo scrive compresso, senza far passare le righe dallo script.

`--with-clickhouse` salva una sola volta ogni tabella che contiene righe, non le tabelle e le viste costruite sopra, che OneUptime ricrea da sé. Le righe vengono scritte non compresse, e un'esecuzione viene rifiutata quando la cartella non ha spazio per contenerle. Nessuno dei due modi salva i vault di indirizzi e utenti degli Eventi di sicurezza, che ricordano chi era un indirizzo o un utente solo per 30 giorni.

Nella destinazione di un backup nativo, `{BACKUP}` diventa il nome del dump, così ogni backup ha un posto tutto suo: ClickHouse non sovrascrive alcun backup, quindi una destinazione con `{DAY}` fallisce un mese dopo, quando il backup di quel giorno è già lì. Un backup `File(...)` ha bisogno di spazio sul disco di ClickHouse, e un'esecuzione viene rifiutata quando ce n'è troppo poco; viene eliminato insieme al suo dump. Uno in S3 resta finché le regole di ciclo di vita del bucket non lo eliminano. Le chiavi non compaiono mai su una riga di comando né in ciò che il backup stampa.

Quando la parte di ClickHouse di un'esecuzione fallisce, l'esecuzione termina con un errore, e Configurazione del server mostra il backup come in errore: dice che PostgreSQL è stato salvato ma il backup di ClickHouse è fallito.

Per ripristinare ClickHouse insieme a PostgreSQL, esegui `npm run restore -- --with-clickhouse`. L'esportazione viene ripristinata in un nuovo database ClickHouse, che solo dopo prende il posto di quello di OneUptime; quest'ultimo viene conservato come `oneuptime_old_<time>`, senza le sue viste materializzate. Se un passaggio non riesce, il database di ClickHouse resta com'era. Quando i dati ripristinati ti soddisfano, elimina quello vecchio con il comando che il ripristino stampa alla fine.

Per ripristinare invece un backup nativo, esegui `npm run restore -- --clickhouse-native-restore`: viene ripristinato allo stesso modo. Il backup annota dove è finito, senza le sue chiavi, accanto al dump in `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt`, quindi uno in S3 viene ripristinato con le chiavi di `CLICKHOUSE_BACKUP_DESTINATION`. Anche `--with-clickhouse` lo ripristina quando il backup non ha un'esportazione. Per ripristinarne uno da un altro luogo, indicalo: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

Per ripristinare PostgreSQL, lascia PostgreSQL in esecuzione e imposta `DATABASE_RESTORE_*` in `config.env` (lasciando vuoto `DATABASE_RESTORE_PASSWORD` si riusa `DATABASE_PASSWORD`). Poi esegui `npm run restore` (o `bash restore.sh`): ripristina il backup più recente nella cartella `Backups`, e prima di chiedere conferma mostra quando è stato creato quel backup, quanto è vecchio, la sua dimensione e la versione che l'ha creato, ed elenca i cinque più recenti. Per ripristinarne un altro, indicalo: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, oppure imposta `DATABASE_RESTORE_FILENAME` sul suo nome. I backup che una release precedente chiamava `db-<day of the month>.backup` si ripristinano allo stesso modo. Prima di chiedere conferma, controlla anche che `ENCRYPTION_SECRET` sia la chiave con cui il backup è stato cifrato, e si ferma quando non lo è: imposta `ENCRYPTION_SECRET` sul valore che aveva nell'installazione che ha creato il backup, poi eseguilo di nuovo. Un backup creato mentre `ENCRYPTION_SECRET` veniva ruotato ha bisogno di entrambe le chiavi di quella rotazione, come le aveva l'installazione che l'ha creato: la nuova come `ENCRYPTION_SECRET`, e quella che ha sostituito come `ENCRYPTION_SECRET_PREVIOUS`.

Il ripristino ferma OneUptime da sé, e lo riavvia alla fine, quindi lascialo in esecuzione. Prima di cambiare qualsiasi cosa, salva il database così com'è in `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` salta questo passaggio). Ripristina il backup in un nuovo database, lo porta alla versione di OneUptime installata, e solo dopo lo mette al posto del database di OneUptime, che conserva come `oneuptimedb_old_<time>`. Se un passaggio fallisce, dice quale, e il database di OneUptime resta com'era. Quando i dati ripristinati ti soddisfano, elimina il vecchio database con il comando che il ripristino stampa alla fine.

Un backup si ripristina sulla versione di OneUptime che l'ha creato, o su una più recente. Per tornare a una versione precedente con un backup creato da essa, esegui `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback`: fa il checkout di quella versione e mette il backup al posto del database prima di avviarla, come descrive [Tornare indietro su Docker Compose](/docs/installation/upgrading#tornare-indietro-su-docker-compose). `npm run rollback` torna indietro fino alla 14.0.94: per una versione più vecchia, fai il checkout del suo tag e imposta `APP_TAG` su di essa, come dice quella sezione, poi ripristina un backup creato da quella versione. Con un tuo PostgreSQL (`DATABASE_RESTORE_HOST`), il suo utente ha bisogno del diritto di creare database (`ALTER USER <user> CREATEDB;`), e deve essere proprietario del database di OneUptime o essere un superuser.

> [!CAUTION]
> `restore.sh` sostituisce l'intero database con il backup: tutto ciò che è cambiato da quando il backup è stato creato sparisce da OneUptime. Chiede conferma prima di iniziare; controlla il backup e il nome del database che mostra.

## Esegui solo ciò che ti serve

Molti server eseguono OneUptime per un solo compito, come sorvegliare siti web e pubblicare una pagina di stato. Un amministratore principale può disattivare i prodotti che nessuno usa, per tutti i progetti del server in una volta, in **Impostazioni > Prodotti** nell'Admin Dashboard.

- Le **preimpostazioni** regolano tutti gli interruttori con un clic: **Monitoraggio e pagine di stato** mantiene Monitor, Incidenti, Reperibilità, Pagine di stato e Manutenzione programmata; **Risposta agli incidenti** aggiunge Avvisi, SLOs, Flussi di lavoro e Runbook; **Tutto** mantiene ogni prodotto. **Scegli i prodotti uno per uno** attiva o disattiva un singolo prodotto. Utenti, Team e Impostazioni del progetto sono sempre attivi.
- Un prodotto disattivato sparisce dal menu **Prodotti** di ogni progetto, dalla Home e dalla ricerca, e **Impostazioni del progetto > Prodotti** lo mostra come disattivato. Un link a una delle sue pagine dice che il prodotto è disattivato su questo server e chi può attivarlo.
- L'API, i flussi di lavoro e le app di Slack, Microsoft Teams, Mattermost e Matrix rifiutano di creare, modificare o eliminare i record del prodotto, e Chiedi all'IA lo esclude. La lettura funziona ancora, perché i prodotti che restano attivi mostrano record di altri: un incidente nomina i suoi monitor.
- OneUptime AI non avvia alcun lavoro sul prodotto: nessuna indagine, bozza di post-mortem, correzione, correzione del codice o insight. Finché Runbook è disattivato, un runbook continua a essere avviato dalla propria pianificazione, dal proprio webhook e dalle proprie regole, e nient'altro ne avvia uno: né una persona, né la correzione automatica, né OneUptime AI, né un playbook di sicurezza, né un flusso di lavoro.
- Non viene eliminato nulla, e ciò che è già in esecuzione continua a funzionare: i monitor continuano i controlli, le pagine di stato pubblicate restano online e la telemetria continua ad arrivare, a meno che tu non fermi anche l'ingestione. Un prodotto riattivato torna com'era.

Per impostare i prodotti come codice, imposta `SERVER_PRODUCTS` in `config.env` (Helm: `products.onThisServer`) su `everything`, `monitoring-and-status-pages`, `incident-response` oppure sui prodotti da tenere attivi, per chiave, come `monitors,incidents,on-call,status-pages`. È un valore iniziale: appena un amministratore salva **Impostazioni > Prodotti**, vale ciò che ha salvato.

### Il profilo Monitoraggio e pagine di stato

Per un server che si limita a sorvegliare siti web e API e a pubblicare pagine di stato, imposta questi valori in `config.env`, poi esegui `npm start`:

```bash
SERVER_PRODUCTS=monitoring-and-status-pages
DISABLE_TELEMETRY_INGESTION=true
GLOBAL_RUNNER_REPLICAS=0
MQTT_INGEST_ENABLED=false
```

| Impostazione | Cosa fa |
| --- | --- |
| `SERVER_PRODUCTS=monitoring-and-status-pages` | Ogni progetto offre Monitor, Incidenti, Reperibilità, Pagine di stato e Manutenzione programmata. |
| `DISABLE_TELEMETRY_INGESTION=true` | OneUptime non conserva nessuno dei log, delle metriche, delle trace o dei profili che riceve. Nemmeno i trap SNMP che le sonde inoltrano vengono conservati come log, ma aprono ancora incidenti e avvisi tramite i monitor che li attendono. Log, Metriche, Tracce, Profili di prestazioni ed Eccezioni risultano disattivati. |
| `GLOBAL_RUNNER_REPLICAS=0` | Il servizio `global-runner` non si avvia. Lo usano solo i runbook e le correzioni del codice di OneUptime AI. |
| `MQTT_INGEST_ENABLED=false` | I listener MQTT a cui inviano i dati i dispositivi IoT sono disattivati. |

Restano in esecuzione sei servizi: `ingress`, `app`, `probe-1`, `browser-runner`, `postgres` e `clickhouse`. ClickHouse resta, perché i monitor vi conservano i loro risultati e i loro log. Su Kubernetes, imposta `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` e `globalRunner.enabled: false` nei tuoi valori Helm.

**Di cosa ha bisogno.** Misurato sulla release 18.3.0 con Docker Compose, ogni servizio limitato agli stessi 4 core di CPU, come su un server con 4 core. La memoria è quella che riporta `docker stats`, la media di cinque letture a 30 secondi di distanza:

| Servizio | A riposo | Con 100 monitor |
| --- | --- | --- |
| `ingress` | 397 MiB | 389 MiB |
| `app` | 623 MiB | 659 MiB |
| `probe-1` | 196 MiB | 173 MiB |
| `postgres` | 186 MiB | 198 MiB |
| `clickhouse` | 550 MiB | 574 MiB |
| `valkey` | 12 MiB | 13 MiB |
| Totale | 1.964 MiB | 2.006 MiB |

A riposo significa 10 minuti dopo che OneUptime è pronto, senza monitor. Con 100 monitor significa 30 minuti dopo aver aggiunto 100 monitor Website che controllano ogni minuto e una pagina di stato pubblica che li mostra. Mentre OneUptime si avvia, i servizi usano di più per un minuto o due: fino a 3.639 MiB in tutto. A riposo nessuno ha usato più di un decimo di un core di CPU.

Dopo quei 30 minuti, i dati di PostgreSQL occupavano 189 MiB e quelli di ClickHouse 322 MiB, quasi tutti log di ClickHouse stesso: i controlli dei monitor occupavano meno di 2 MiB.

Questo profilo gira quindi su un server con 4 core di CPU e 6 GB di memoria, con margine per il sistema, Docker e un aggiornamento. nginx in `ingress` avvia un worker per core, quindi su un server con più core usa di più: circa 655 MiB con 32 core.

Con le impostazioni predefinite, una sonda controlla fino a 50 monitor alla volta: 5 worker (`GLOBAL_PROBE_1_MONITORING_WORKERS`) da 10 monitor ciascuno (`GLOBAL_PROBE_1_MONITOR_FETCH_LIMIT`). Ne chiede altri appena ha spazio, quindi non è limitata a 50 monitor al minuto: misurata con 252 monitor di siti web, API e porte che controllano ogni minuto, ha controllato ciascuno di essi ogni minuto. La misura qui sopra ha mantenuto queste impostazioni predefinite: la sonda ha controllato ciascuno dei 100 monitor ogni minuto. Una sonda che resta indietro lo segnala in Integrità di OneUptime, nel Pannello amministratore: alza una delle due impostazioni in `config.env` perché ne controlli di più alla volta.

## Limiti di memoria

Su un server in cui Docker ha meno di 16 GB di memoria, `npm start` dà a ClickHouse, Valkey e `probe-1` un proprio limite di memoria e lo scrive in `config.env`. I servizi di OneUptime non eseguono più Node.js e non hanno alcun limite da impostare: `npm start` tiene invece da parte una quota della memoria per ciascuno, quanta ne aveva il suo heap Node.js. Un momento di carico fa allora lavorare un servizio entro il proprio limite, invece di lasciare senza memoria l'intero server. Con gli shared buffers di PostgreSQL e le quote tenute da parte, i limiti arrivano insieme a circa quattro quinti della memoria, e `npm start` mostra ciò che ha impostato.

| Impostazione | Cosa limita | Quota della memoria | Almeno |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in byte | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` e `browser-runner`, ciascuno per sé: la sonda e i browser delle sue esecuzioni sintetiche | — | 2048 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` vale 2048 MB su ogni server in cui viene impostato: spazio in `browser-runner` per un'esecuzione sintetica fino a 1,5 GiB, così `probe-1` fa le sue esecuzioni sintetiche una alla volta, come dice il log di `browser-runner` all'avvio. Non rientra nei quattro quinti, perché il browser di un'esecuzione, di solito da 600 a 900 MiB, occupa la sua memoria solo finché l'esecuzione dura. Finché `config.env` imposta `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` o `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`, `npm start` non dà alcun limite a `probe-1`, e lo segnala a ogni avvio: un `config.env` della versione 18.3.0 o precedente li imposta a `4` e `1610612736`, quattro esecuzioni insieme fino a 1,5 GiB ciascuna, che 2048 MB non possono contenere. Svuota entrambi perché il limite venga impostato.

`npm start` compila un'impostazione vuota o mancante, e mantiene un valore che hai impostato: un'impostazione che svuoti viene dimensionata di nuovo all'avvio successivo. Con 16 GB o più non ne imposta nessuna, e ogni servizio mantiene il proprio valore predefinito. Non ne imposta nessuna nemmeno con l'overlay a bassa RAM, che limita da sé ogni container. Un'installazione precedente a queste impostazioni ha `VALKEY_MAX_MEMORY=2gb` in `config.env`, che `npm start` mantiene: quando dice che i limiti occupano troppa memoria, svuota quell'impostazione.

`npm start` scrive anche in `config.env` la memoria per cui ha dimensionato i limiti, come `ONEUPTIME_MEMORY_SIZED_FOR`. Quando la memoria di Docker cambia di più del 5%, come quando ridimensioni il server, dimensiona di nuovo ogni limite che ha ancora il valore che ha scritto. Con 16 GB o più, e senza l'overlay di scala, li svuota, così ogni servizio torna al proprio valore predefinito. Stampa ogni limite che ha cambiato. Un limite che hai cambiato resta come l'hai impostato; quando è meno della metà di ciò che `npm start` gli darebbe, `npm start` lo segnala a ogni avvio.

ClickHouse rifiuta una query che lo porterebbe oltre il suo limite, e un Valkey pieno rifiuta le scritture, che i mittenti della telemetria ritentano. Un `config.env` di prima della 19.0.0 può contenere ancora gli heap Node.js che `npm start` vi ha scritto, come `APP_NODE_MAX_HEAP_MB`: `npm start` svuota ciascuno di quelli che hanno ancora il valore che ha scritto, perché niente li legge più, e il server nomina quello che hai impostato tu.

Con l'overlay di scala, `npm start` dimensiona i limiti su ogni server, anche con 16 GB o più, e tiene da parte una quota per ogni replica dei servizi `worker`, `critical-worker` e `telemetry-writer` dell'overlay. Il suo Valkey prende `SCALE_VALKEY_MAX_MEMORY`, 4 GB se vuota, invece di `VALKEY_MAX_MEMORY`, e PostgreSQL 1 GB di shared buffers. L'overlay avvia quel Valkey solo quando `COMPOSE_PROFILES` nomina un profilo, uno qualsiasi: con il solo overlay, `npm start` non ne conta nessuno e lascia i 4 GB a ClickHouse. Così le quote dei servizi sono più piccole, e ClickHouse prende ciò che resta dell'85% della memoria. Per nessun servizio si tengono da parte più di 8096 MB.

| Impostazione | Cosa limita | Quota della memoria | Almeno |
| --- | --- | --- | --- |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in byte | Il resto dell'85% | 1024 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | `probe-1` e `browser-runner`, ciascuno per sé: la sonda e i browser delle sue esecuzioni sintetiche | 1/8 | 2048 MB |

Su un server da 16 GB con ogni livello alle sue due repliche, i limiti arrivano all'85% della memoria. `probe-1` esegue un controllo sintetico alla volta su un server da 16 GB, due insieme con 32 GB, e quattro con 64 GB. Quando `WORKER_REPLICAS`, `CRITICAL_WORKER_REPLICAS` o `TELEMETRY_WRITER_REPLICAS` esegue più repliche e porta i limiti oltre i nove decimi della memoria, `npm start` indica l'impostazione da abbassare. Togli l'overlay su un server da 16 GB o più, e `npm start` svuota i limiti che aveva scritto.

## Profili a bassa RAM e di scalabilità

Due file overlay di Compose accompagnano `docker-compose.yml` per dimensionare OneUptime su host con risorse limitate o server multi-core senza modificare il file di base.

### Overlay a bassa RAM (server da 4–8 GB)

Sovrapponi `docker-compose.low-ram.yml` per limitare la memoria dei container, calibrare PostgreSQL (`shared_buffers=128MB`, `effective_cache_size=384MB`, `max_connections=100`), limitare Valkey (`VALKEY_MAX_MEMORY=256mb`) e le mark cache di ClickHouse (`64 MiB` / `32 MiB`), disattivare l'ingestione della telemetria e saltare `global-runner`:

```ini title="config.env"
ONEUPTIME_COMPOSE_OVERLAY=low-ram
SERVER_PRODUCTS=monitoring-and-status-pages
```

```bash
npm start
```

L'overlay limita `ingress` a 512 MiB e il suo nginx a due worker invece di uno per core, quindi su un server con più core non gli serve più memoria. Per un altro numero, imposta `NGINX_WORKER_PROCESSES` in `config.env` ed esegui di nuovo il comando qui sopra: ogni worker usa circa 7 MiB, e con quattro `ingress` ha usato 359 MiB sulla release 18.3.0.

`npm start`, `npm run update` e gli altri script npm aggiungono l'overlay finché `config.env` lo indica, con un `docker-compose.override.yml` dopo di esso quando ne tieni uno. `SERVER_PRODUCTS=monitoring-and-status-pages` dà a ogni progetto i prodotti per cui l'overlay è dimensionato: monitoraggio, pagine di stato, incidenti e reperibilità. L'ingestione della telemetria resta disattivata con l'overlay, qualunque cosa dica `SERVER_PRODUCTS`.

Dove Docker ha meno di 8 GB, il programma di installazione chiede se eseguire questo profilo, e lo stesso fa `npm start` in un terminale: la risposta va in `config.env`, e `ONEUPTIME_COMPOSE_OVERLAY=none` registra un no, così nessuno dei due lo chiede di nuovo. Per eseguire lo stack completo, imposta `ONEUPTIME_COMPOSE_OVERLAY=none`, e `SERVER_PRODUCTS` sui prodotti che vuoi, poi esegui `npm start`. Un `config.env` che indica l'overlay in `COMPOSE_FILE`, come diceva in passato questa guida, continua a funzionare.

### Overlay di scala e profili opzionali (server da 16+ GB)

Sovrapponi `docker-compose.scale.yml` per aumentare i limiti di memoria di PostgreSQL, ClickHouse e Valkey e isolare opzionalmente i livelli dedicati `worker`, `critical-worker`, `telemetry-writer` e `pgbouncer` tramite profili Docker Compose:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,critical-worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
WORKER_QUEUES=-critical
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Metti queste righe in `config.env`, tenendo solo i profili che usi e le loro impostazioni dalla tabella qui sotto, poi esegui `npm start`. `npm start` e `npm run update` eseguono Compose con `config.env`, quindi entrambi mantengono l'overlay e i suoi profili. `COMPOSE_PROFILES` elenca ogni profilo che usi: con il ClamAV incluso, `COMPOSE_PROFILES=clamav,worker`. Mantengono anche un `docker-compose.override.yml`: Compose lo legge da sé solo finché `COMPOSE_FILE` non è impostata, quindi lo aggiungono dopo i file che `COMPOSE_FILE` indica.

| Profilo | Cosa aggiunge | Impostazioni corrispondenti in `config.env` |
| --- | --- | --- |
| `worker` | Worker che eseguono i job in background al posto di `app` (`WORKER_REPLICAS`, predefinito `2`). | Imposta `DISABLE_QUEUE_WORKERS=true` così che `app` gestisca solo API/UI/ingestione. |
| `critical-worker` | Worker che si occupano da soli degli avvisi di reperibilità e delle escalation, dei risultati delle sonde, delle valutazioni dei monitor di telemetria e dei seguiti dei nuovi incidenti, così un'ondata di telemetria non può rallentarli (`CRITICAL_WORKER_REPLICAS`, predefinito `2`). | Imposta `WORKER_QUEUES=-critical` così che `app` e `worker` lascino loro quelle code. |
| `telemetry-writer` | Livello di scrittura fan-in ClickHouse a dimensione fissa (`TELEMETRY_WRITER_REPLICAS`, predefinito `2`). | Imposta `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | Pooler di connessioni transazionali PgBouncer sulla porta interna `6432`. | Imposta `DATABASE_HOST=pgbouncer` e `DATABASE_PORT=6432`. |

`npm start` si ferma prima di avviare qualsiasi cosa finché `config.env` affida lavoro a un livello che non verrebbe eseguito, e dice cosa aggiungere: `DISABLE_QUEUE_WORKERS=true` senza un servizio `worker` lascerebbe le code a nessuno, quindi non verrebbe inviata alcuna notifica né eseguito alcun job pianificato, e `WORKER_QUEUES=-critical` senza un servizio `critical-worker` lascerebbe gli avvisi di reperibilità a nessuno. Quando un livello viene eseguito su un altro server, come dei worker che prendono i loro job dal PostgreSQL di questo server, indicalo in `config.env`, come in `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

I container `worker` avviano solo i worker delle code (`APP_ROLE=worker`), e i container `telemetry-writer` solo gli endpoint di telemetria (`APP_ROLE=telemetry-writer`): nessuno dei due serve l'API, l'interfaccia o la documentazione, né ascolta OTLP su gRPC o MQTT. Perché uno di essi avvii anche API, interfaccia e documentazione, imposta `WORKER_APP_ROLE=all` o `TELEMETRY_WRITER_APP_ROLE=all` in `config.env`. I container `critical-worker` avviano solo i worker delle code critiche (`APP_ROLE=critical-worker`, `WORKER_QUEUES=critical`), qualunque cosa `WORKER_QUEUES` in `config.env` dia agli altri.

Con l'overlay, `npm start` dimensiona sul server i limiti di memoria e tiene da parte una quota della memoria per ogni `worker`, `critical-worker` e `telemetry-writer`, come dice la sezione sui limiti di memoria più sopra.

Puoi anche regolare con precisione i limiti dei datastore direttamente in `config.env` tramite `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE`, e la memoria di Valkey: con questo overlay è `SCALE_VALKEY_MAX_MEMORY` (`4gb` se vuota), non `VALKEY_MAX_MEMORY`.

Con il profilo `pgbouncer`, PostgreSQL vede solo le connessioni che apre il pool di PgBouncer: al massimo `PGBOUNCER_DEFAULT_POOL_SIZE` (200 per impostazione predefinita), con il tetto di `PGBOUNCER_MAX_DB_CONNECTIONS`. Quando sono tutte in uso, le istruzioni attendono in PgBouncer e, dopo `PGBOUNCER_QUERY_WAIT_TIMEOUT` (30 secondi), vengono rifiutate. **Integrità > Capacità** legge il pool di PgBouncer: quando un'istruzione vi ha atteso un secondo, o ci sono istruzioni in attesa in due letture a un secondo di distanza, **Connessioni PostgreSQL** è vicino al suo limite e gli amministratori principali ricevono un'email. Un pool pieno senza nulla in attesa è sano. Aumenta `PGBOUNCER_DEFAULT_POOL_SIZE` in `config.env`, entro `PGBOUNCER_MAX_DB_CONNECTIONS` (450 per impostazione predefinita) e `POSTGRES_MAX_CONNECTIONS` (500 per impostazione predefinita), aumentando anche questi quando serve di più, ed esegui `npm start`. Oppure dai più CPU a PostgreSQL, così ogni istruzione tiene la sua connessione per meno tempo. Oltre alle connessioni del pool, PostgreSQL ne ha una per ogni server che esegue job in background, dalla quale il server viene a sapere dei nuovi job.

Per mantenere l'overlay e i suoi profili con `npm start` e `npm run update`, impostali in `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, e `COMPOSE_PROFILES` con i profili che esegui, come `worker,pgbouncer`. `config.example.env` elenca ogni impostazione che l'overlay legge.

Per sapere se un server ha bisogno dell'overlay, apri **Admin Dashboard → Integrità di OneUptime → Capacità**. Il **Piano di capacità** dice se qualcosa sul server è al limite: una soglia quasi raggiunta, o telemetria rifiutata. Quando è così, stampa le righe di `config.env` che eseguono i livelli del profilo `medium`, unite ai file e ai profili che `config.env` indica già, poi `npm start`.

## Mettere i dati di OneUptime su un disco dedicato

PostgreSQL, ClickHouse, Valkey e ClamAV conservano i loro dati in volumi Docker, sotto la cartella dei dati di Docker: `/var/lib/docker` a meno che tu non l'abbia spostata. Sulla maggior parte dei server cloud si trova sul piccolo disco di sistema, anche quando è collegato un disco più grande per i dati, quindi OneUptime riempie il disco di sistema e lascia vuoto quello più grande. `npm start` avvisa quando la cartella dei dati di Docker è su un disco sotto i 100 GB mentre ne è montato uno più grande, e `npm start` e `npm run doctor` avvisano quando è libero meno di un quinto del suo disco. Per vedere dove Docker tiene i suoi dati, e quanto spazio ha quel disco:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

Questi passaggi spostano la cartella dei dati di Docker, e con essa i dati di OneUptime, su un disco montato su `/data`: metti al suo posto il punto di montaggio del tuo disco. OneUptime è fermo dal primo passaggio finché non si avvia di nuovo, e la copia dura di più quanti più dati ci sono. Se Docker usa l'archivio di immagini di containerd, le immagini restano in `/var/lib/containerd`, sul disco di sistema: i dati di OneUptime si spostano comunque. Su un nuovo server non c'è nulla da copiare: prima del primo `npm start`, imposta `data-root` come dice il terzo passaggio, poi esegui `sudo systemctl restart docker`.

:::steps
### Ferma OneUptime e Docker

Nella cartella `oneuptime`:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Copia i dati di Docker sul disco

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` mantiene il proprietario e i permessi di ogni file: installalo prima se il server non ce l'ha. La vecchia cartella dei dati resta, rinominata, finché OneUptime non viene eseguito da quella nuova.

### Punta Docker al disco

Imposta `data-root` in `/etc/docker/daemon.json`. Se il file non c'è, crealo con questo:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

Se c'è, aggiungi la riga `data-root` dentro le sue parentesi graffe, con una virgola tra essa e la riga precedente.

### Avvia Docker e OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

Il secondo comando stampa `/data/docker`. Se Docker o OneUptime non si avvia, rimetti le cose com'erano: esegui `sudo systemctl stop docker docker.socket`, togli la riga `data-root` da `/etc/docker/daemon.json`, esegui `sudo mv /var/lib/docker.old /var/lib/docker` e `sudo systemctl start docker`, poi `npm start`.

### Elimina la vecchia copia

Quando OneUptime mostra i tuoi monitor, incidenti e telemetria come prima:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Ingrandisci il disco

Quando il disco su cui Docker tiene i suoi dati si riempie, un server cloud può ingrandirlo sul posto mentre OneUptime è in esecuzione. Ingrandisci il disco nella console del tuo provider, poi ingrandisci la sua partizione e il suo file system sul server. Per vedere quali sono:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

Per un file system ext4 sulla partizione 1 di `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

Per XFS, ingrandisci invece il file system con `sudo xfs_growfs` e il suo punto di montaggio, come `sudo xfs_growfs /`. Un disco senza partizioni richiede solo di ingrandire il suo file system. Con LVM, ingrandisci la partizione, poi il volume fisico e il volume logico con il suo file system, come `sudo pvresize /dev/sda2` e `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` è incluso nel pacchetto `cloud-guest-utils` (`cloud-utils-growpart` sui sistemi basati su RHEL).

## Eseguire le operazioni quotidiane

`./oneuptime`, nella cartella in cui è installato OneUptime, esegue le operazioni quotidiane di un'installazione Docker Compose. Ognuna agisce solo sul progetto Compose di questa installazione: nessun comando ferma o rimuove i container, le immagini o i volumi di qualsiasi altra cosa sul server.

```bash
./oneuptime start              # start OneUptime with config.env
./oneuptime stop               # stop it, and keep its data
./oneuptime restart worker     # restart one service
./oneuptime status             # its containers, then what needs attention
./oneuptime logs app           # the last 100 lines of the app's log
./oneuptime logs app -f        # and follow it
./oneuptime doctor             # check the installation
./oneuptime update             # update to the latest release
./oneuptime backup             # back up its data
./oneuptime help               # every command
```

`logs`, `ps`, `stop` e `restart` richiedono solo Docker, quindi funzionano su un server senza Node.js né npm. Gli altri comandi eseguono gli stessi script di `npm start`, `npm run update` e degli altri, con Node.js e senza npm, tranne `upgrade`, che richiede npm come `npm run upgrade`. Gli script npm funzionano ancora. Passa a `npm run logs` il servizio dopo `--`, come in `npm run logs -- app`: npm avvisa che `--services=app` smetterà di funzionare. Quando è `./oneuptime doctor` a eseguire il doctor, le sue correzioni nominano comandi `./oneuptime`.

### Cambiare l'indirizzo, HTTPS o i prodotti

L'installer chiede l'indirizzo a cui le persone aprono OneUptime, come si connettono in HTTPS e quali prodotti esegue, ma solo su un server nuovo. `./oneuptime configure` pone le stesse domande su un'installazione che hai già. Ogni domanda mostra il valore attuale da `config.env`, che mantieni premendo Invio. Cambia solo le impostazioni che hai cambiato, poi avvia OneUptime con esse. Docker Compose ricrea solo i container le cui impostazioni sono cambiate.

```bash
./oneuptime configure
```

Per dare le risposte senza che vengano chieste, come in uno script:

```bash
./oneuptime configure --host oneuptime.example.com --https letsencrypt --email ops@example.com --products everything
```

`--https` accetta `http`, `letsencrypt` o `proxy` (il tuo reverse proxy). `--products` accetta `everything`, `monitoring-and-status-pages` o `incident-response`. Aggiungi `--no-restart` per cambiare `config.env` senza avviare OneUptime.

Per leggere o cambiare una singola impostazione, poi avviare OneUptime con essa:

```bash
./oneuptime config get HOST
./oneuptime config set SERVER_PRODUCTS monitoring-and-status-pages
./oneuptime start
```

`config set` dice quali servizi leggono l'impostazione, e `./oneuptime start` li ricrea con essa. Rifiuta un nome che nessuna parte di OneUptime legge, e indica l'impostazione che probabilmente intendevi.

### Avviare OneUptime all'avvio del server

```bash
./oneuptime enable-boot
```

Così systemd avvia Docker all'avvio del server. Docker poi riavvia i container di OneUptime.

## Aggiornare OneUptime

Fai prima un backup, poi esegui:

```bash
git checkout release
npm run update
```

`npm run update` aggiunge al tuo `config.env` le nuove impostazioni di `config.example.env` (i tuoi valori restano), scarica le nuove immagini e avvia la nuova release. Come `npm start`, termina con **OneUptime is up!**

Le nuove impostazioni vanno alla fine di `config.env`, sotto una riga che indica la release, ciascuna con il commento di `config.example.env` che la spiega, e `npm run update` ne stampa i nomi. Un'impostazione che nessuna release legge più resta dov'è: `npm run update` la indica, così puoi eliminarne la riga.

La release in esecuzione continua a servire mentre quella nuova si avvia. Prima vengono eseguite le migrazioni del database della nuova release, in un container a parte. La maggior parte richiede pochi secondi. Una che costruisce un indice su una tabella grande, o che attende un lock, può richiedere molti minuti. Lasciala finire: fermarla annulla la migrazione, e il successivo `npm start` la esegue di nuovo. Poi la nuova app si avvia accanto alla vecchia, e ne prende il posto quando è pronta. Nel frattempo OneUptime non risponde per circa due secondi, mentre Docker sostituisce `ingress`. Se la nuova app non diventa pronta, la vecchia continua a servire, e `npm run update` si ferma e dice perché, con le ultime righe del suo log.

Docker dà alla vecchia app un minuto per fermarsi. L'app lo usa per completare i job in background che sta eseguendo e per salvare i dati che tiene in memoria. Un job ancora in esecuzione verso la fine di quel minuto viene fermato, e la coda lo riavvia dopo qualche minuto.

La seconda app ha bisogno di 512 MB di memoria libera per circa un minuto. Se ce n'è di meno, `npm start` lo dice, la vecchia app si ferma per prima, e OneUptime non risponde finché la nuova non è pronta. Le migrazioni vengono allora eseguite all'avvio della nuova app, e Docker le dà 20 minuti. Se durano di più, `npm run update` si ferma con `dependency failed to start`, e `npm run doctor` indica la migrazione ancora in esecuzione. Quando ha finito, esegui `npm start` per avviare il resto.

Prima di scaricare, `npm run update` controlla che il disco dove Docker tiene le sue immagini abbia spazio per quelle nuove: all'incirca quanto occupano le immagini di OneUptime in esecuzione adesso, più 2 GB per i database. Se ce n'è meno, si ferma prima di cambiare qualsiasi cosa e dice quanto liberare; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` aggiorna comunque. Quando la nuova release è avviata, rimuove le immagini delle release precedenti che nessun container usa, così non riempiono il disco un aggiornamento dopo l'altro. Rimuove solo le immagini di OneUptime rimaste senza tag e quelle eseguite da questa installazione, mai un'immagine usata da un container e mai un volume. Un'immagine con un tag resta finché un'altra installazione sul server può averne ancora bisogno, come una copia di staging ferma: viene nominata, con il `docker image rm` che la rimuove quando più nulla ne ha bisogno. Per tenerle, esegui `npm run update -- --keep-old-images` oppure imposta `ONEUPTIME_KEEP_OLD_IMAGES=true` in `config.env`. `npm run cleanup` le rimuove ogni volta che lo esegui.

`npm run update` controlla anche ciò che serve per scaricare le immagini prima di cambiare qualsiasi cosa, come fa `npm start`: avvisa quando questo server esce tramite un proxy e il daemon Docker non ne ha uno, e si ferma davanti a un `IMAGE_REGISTRY` che Docker Compose rifiuta. `ONEUPTIME_SKIP_PREFLIGHT=true npm run update` salta questi controlli. Quando il download non riesce, Docker dice perché, e `npm run update` dice a che punto sei: la release in esecuzione resta in esecuzione, e i file di questa cartella e `config.env` sono ormai quelli della nuova release. Quando Docker riesce a scaricare, esegui di nuovo `npm run update`.

Prima di cambiare qualsiasi cosa, `npm run update` chiede se eseguire `npm run backup`. Con i backup della Enterprise Edition configurati e i backup pianificati attivi, fa invece fare il backup di PostgreSQL all'app in esecuzione, quando la nuova release ha migrazioni del database da eseguire, e attende quel backup: quando fallisce, l'aggiornamento si ferma con il suo errore e non cambia nulla. Con `npm run backup` pianificato ogni notte e nessuno al terminale a rispondere, come in un cron job, esegue prima `npm run backup`, a meno che la nuova release non abbia migrazioni da eseguire. `ONEUPTIME_SKIP_BACKUP=true npm run update` non fa alcun backup, e `SKIP_PRE_UPGRADE_BACKUP=true npm run update` nessuno di quelli della Enterprise Edition.

`npm run upgrade` fa tutto questo, e di più: si ferma prima di cambiare qualsiasi cosa quando `npm run doctor` trova qualcosa da correggere, e dice dopo che cosa è comparso e che cosa è sparito. Vedi [Aggiornare con un solo comando](/docs/installation/upgrading#aggiornare-con-un-solo-comando).

Passare a una nuova versione major (dalla 13 alla 14, per esempio) può richiedere di più: leggi [Aggiornamento di OneUptime](/docs/installation/upgrading) prima di iniziare.

`APP_TAG=release` in `config.env` scarica sempre l'ultima release della Community Edition. Per restare su una versione, imposta `APP_TAG` sul suo numero, per esempio `14.0.22`. Per la Enterprise Edition, i tag sono `enterprise-release` e `enterprise-14.0.22`.

Per seguire invece il canale stable, imposta `APP_TAG=stable` (`enterprise-stable` per la Enterprise Edition) ed esegui `npm run update`: questa cartella segue allora il branch `stable`, che contiene la release più recente uscita da una settimana senza una release correttiva. [Canali di release](/docs/installation/upgrading#canali-di-release) dice di più.

Per passare a una release e restarci, esegui `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: fa il checkout dei file di quella release e imposta `APP_TAG` su di essa, così le immagini della release girano con i suoi file. `npm run update` si ferma prima di cambiare qualsiasi cosa quando l'aggiornamento salterebbe una versione principale, e stampa questo comando per ogni versione principale, una alla volta.

Su un server senza accesso a internet, `npm run update` prende la release da un bundle che `air-gap.sh` ha salvato su una macchina che raggiunge GitHub e Docker Hub: `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update` lo verifica, ne carica le immagini e porta i file a quella release, senza `docker compose pull`. Quando `npm run update` non riesce a raggiungere GitHub e non ha un bundle, lo dice e non cambia nulla. `IMAGE_REGISTRY` in `config.env` scarica ogni immagine dal tuo registry invece che da Docker Hub. Vedi [Docker Compose senza accesso a internet](/docs/installation/air-gapped#docker-compose).

Un'impostazione ancora a un valore predefinito che una release successiva ha cambiato di proposito non è un valore tuo: `npm run update` imposta il nuovo valore predefinito, oppure dice cosa è cambiato dove il nuovo valore cambia ciò che fa OneUptime, come elenca [Impostazioni il cui valore predefinito è cambiato](/docs/installation/upgrading#impostazioni-il-cui-valore-predefinito-è-cambiato). `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env` mantiene le impostazioni che indica.

Prima di fare il backup di qualsiasi cosa o di scaricare un'immagine, `npm run update` elenca le modifiche incompatibili tra la release in esecuzione e quella a cui passa, con il titolo che danno loro le note di ogni release, e in un terminale chiede se continuare, come dice [Modifiche incompatibili tra le versioni](/docs/installation/upgrading#modifiche-incompatibili-tra-le-versioni).

### Sposta PostgreSQL a una versione principale più recente

Una nuova installazione esegue PostgreSQL 17: `npm start` imposta `POSTGRES_VERSION=17` in `config.env` prima del primo avvio di PostgreSQL. Un'installazione il cui `config.env` non ha `POSTGRES_VERSION`, come ogni installazione creata prima, esegue PostgreSQL 15, che raggiunge la fine del supporto l'11 novembre 2027: Integrità di OneUptime avvisa da sei mesi prima di quel giorno. PostgreSQL non si avvia su dati creati da un'altra versione principale, quindi una nuova immagine non basta: i dati si spostano con un dump e un ripristino, che esegue `npm run upgrade-postgres`. Fai prima un backup, poi eseguilo nella cartella `oneuptime`:

```bash
npm run backup
npm run upgrade-postgres
```

Ferma OneUptime, esporta il database con PostgreSQL 15 nella cartella dei backup, avvia PostgreSQL 17 su un nuovo volume, `oneuptime_postgres-17`, vi ripristina il dump e conta le righe di ogni tabella da entrambe le parti. Quando corrispondono, imposta `POSTGRES_VERSION=17` e `POSTGRES_VOLUME=postgres-17` in `config.env` e avvia OneUptime su PostgreSQL 17. Quando un passaggio fallisce, rimuove il nuovo volume e avvia di nuovo OneUptime su PostgreSQL 15 e sul volume `oneuptime_postgres`, che contengono i tuoi dati come prima.

- OneUptime è fermo mentre viene eseguito, per tutto il tempo che richiedono il dump e il ripristino.
- Il disco ha bisogno di spazio per il dump e per una seconda copia del database.
- Su un server che non può raggiungere Docker Hub, carica prima l'immagine `postgres:17` con `docker load`.
- Con un tuo PostgreSQL (`DATABASE_HOST`), non cambia nulla: aggiorna il tuo come descrive il suo fornitore.
- L'avvio rapido autonomo non ha `npm run upgrade-postgres`: `compose.quickstart.yml` esegue PostgreSQL 15.

Il volume `oneuptime_postgres` e il dump restano. Quando OneUptime funziona su PostgreSQL 17, rimuovi il volume con `docker volume rm oneuptime_postgres`. Dopo lo spostamento, tornare a una release precedente a `POSTGRES_VERSION`, con `npm run rollback` o `ONEUPTIME_UPDATE_TO`, si ferma senza cambiare nulla: quella release avvierebbe PostgreSQL 15 sul vecchio volume, senza ciò che è stato scritto da allora.

## Disinstallare OneUptime

Ferma OneUptime e rimuovi i suoi container e la sua rete:

```bash
npm run down
```

I tuoi dati restano nei volumi `oneuptime_postgres` e `oneuptime_clickhouse`, e la cartella `oneuptime` conserva `config.env` e i tuoi backup. Per eliminare anche i dati:

```bash
sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans
```

Poi elimina la cartella `oneuptime`.

> [!CAUTION]
> `--volumes` elimina per sempre ogni monitor, incidente, utente e tutta la telemetria. Fai prima un backup se potrebbe servirti qualcosa.

Dopo `npm run upgrade-postgres`, i dati di PostgreSQL sono nel volume `oneuptime_postgres-17`, e `oneuptime_postgres` conserva i dati di prima dello spostamento finché non lo rimuovi.

## Gestire l'avvio rapido autonomo

Questi passaggi riguardano l'[avvio rapido autonomo](#avvio-rapido-autonomo-senza-clonazione-senza-nodejs). Eseguili nella cartella che contiene `compose.quickstart.yml`. Per fermarlo, esegui `docker compose -f compose.quickstart.yml down`: i suoi dati restano nei suoi volumi, a meno che tu non aggiunga `--volumes`, che li elimina per sempre.

### Aggiornare l'avvio rapido

Fai prima un backup. Poi scarica di nuovo entrambi i file nella stessa cartella, dove resta il tuo `.env`, scarica le nuove immagini e avviale:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml pull
docker compose -f compose.quickstart.yml up -d
```

Scarica il file ogni volta: contiene le impostazioni di ogni release e i loro valori predefiniti, che servono alle nuove immagini. Prima di passare a una nuova versione principale, leggi [Aggiornamento](/docs/installation/upgrading).

Il nuovo file porta anche ogni valore predefinito che è cambiato, per ogni impostazione che il tuo `.env` omette, senza gli avvisi che `npm run update` dà prima: [Impostazioni il cui valore predefinito è cambiato](/docs/installation/upgrading#impostazioni-il-cui-valore-predefinito-è-cambiato) le elenca. Se il tuo `.env` fa puntare l'avvio rapido a un tuo PostgreSQL via TLS, OneUptime verifica il certificato del database a partire dalla release successiva alla 18.4.0 (`DATABASE_SSL_REJECT_UNAUTHORIZED` è `true`), e non si connette quando la verifica non riesce. Prima di aggiornare, metti la CA che l'ha firmato in `DATABASE_SSL_CA` in `.env`, a meno che non sia stata una CA pubblica, oppure imposta lì `DATABASE_SSL_REJECT_UNAUTHORIZED=false` per connetterti senza verificarlo, come prima.

Le migrazioni del database della nuova release vengono eseguite all'avvio dell'app: `up -d` le attende fino a 20 minuti, e avvia `ingress`, `probe-1` e `global-runner` quando l'app è pronta. Se si ferma con `dependency failed to start` mentre `docker compose -f compose.quickstart.yml logs app` dice ancora `Still applying`, lascia finire la migrazione, poi esegui di nuovo `docker compose -f compose.quickstart.yml up -d`.

Fino alla 18.7 l'avvio rapido eseguiva un Valkey, che teneva i job in coda e le approvazioni dei flussi di lavoro a cui nessuno aveva ancora risposto. La nuova release non ne ha bisogno. Quando aggiorni da lì, prende in carico da sola ciò che il vecchio Valkey tiene ancora, e `up -d` lascia in esecuzione quel container per questo. Un'ora dopo, rimuovi il container:

```bash
docker compose -f compose.quickstart.yml rm --stop --force valkey
```

Per eseguire comunque un Valkey con l'avvio rapido, imposta `COMPOSE_PROFILES=ha` e `VALKEY_HOST=valkey` nel `.env`, oppure `COMPOSE_PROFILES=clamav,ha` se esegui anche ClamAV. Non tiene nulla su disco, quindi quando si riavvia i contatori dei limiti di frequenza ricominciano da capo. Imposta lì anche `VALKEY_APPEND_ONLY=yes` per conservarli nel suo volume `valkey`. Il ClamAV incluso si avvia solo quando il `.env` contiene `COMPOSE_PROFILES=clamav`, e OneUptime analizza con esso i file caricati quando c'è anche `CLAMAV_HOST=clamav`.

Il nuovo file monta anche la cartella `certs` accanto a sé nell'ingress, e il file indicato da `TRUSTED_CA_CERTIFICATES_FILE` nell'app, nell'ingress, nella sonda, nel Runner globale e nel doctor, come fa l'installazione completa: il tuo certificato e la tua autorità di certificazione funzionano dal `.env`. Docker crea la cartella `certs`, vuota, se non c'è. Se il tuo `.env` imposta già `TRUSTED_CA_CERTIFICATES_FILE`, che prima non raggiungeva alcun container, metti il file al suo posto prima dell'aggiornamento: finché manca, `up -d` si ferma con il messaggio di Docker `bind source path does not exist` prima di sostituire qualsiasi container.

### Fare il backup dell'avvio rapido

PostgreSQL contiene tutto ciò che configuri. L'avvio rapido ne tiene le chiavi nei suoi volumi `server-secrets` e `agent-secrets`: `ENCRYPTION_SECRET`, che cifra le password che OneUptime memorizza, come quella del tuo server SMTP, la password del database e la chiave della sonda. Fai il backup del database e delle chiavi insieme, con il tuo `.env`:

```bash
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > oneuptime.dump
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -cf - oneuptime-secrets oneuptime-agent-secrets > oneuptime-secrets.tar
```

Chiunque abbia `oneuptime-secrets.tar` può leggere ciò che contiene il dump: tieni entrambi fuori dal server, dove solo tu puoi leggerli. La telemetria in ClickHouse non è inclusa. Fai il backup ogni giorno, per esempio con cron, poi conferma **Questo server ha i backup** in Configurazione del server nell'Admin Dashboard.

### Ripristinare l'avvio rapido

Ripristina in un avvio rapido che non è mai stato avviato: in una cartella su un altro server, o in una cartella con un altro nome su questo, perché Docker Compose dà ai volumi il nome della cartella. Mettici i due file come in [Avvio rapido autonomo](#avvio-rapido-autonomo-senza-clonazione-senza-nodejs), con il tuo `.env`, `oneuptime.dump` e `oneuptime-secrets.tar`, poi esegui:

```bash
docker compose -f compose.quickstart.yml run --rm -T init-secrets tar -C /run -xf - < oneuptime-secrets.tar
docker compose -f compose.quickstart.yml up -d postgres
docker compose -f compose.quickstart.yml exec -T postgres sh -c 'until pg_isready -q -h 127.0.0.1; do sleep 1; done; pg_restore -U "$POSTGRES_USER" -d "$POSTGRES_DB" --no-owner --no-acl --exit-on-error' < oneuptime.dump
docker compose -f compose.quickstart.yml up -d
```

Le chiavi tornano al loro posto prima che PostgreSQL venga creato, quindi viene creato con la vecchia password del database, e OneUptime legge ciò che il vecchio server ha cifrato, compresa la tua password SMTP. Un backup si ripristina sulla versione di OneUptime che l'ha creato, o su una più recente. Per ripristinare in un avvio rapido già avviato, elimina prima i suoi dati con `docker compose -f compose.quickstart.yml down --volumes`.

## Controllare l'installazione

Quando qualcosa non funziona, esegui il doctor nella cartella `oneuptime`:

```bash
npm run doctor
```

Elenca cosa non va, prima il più grave, ogni riga con la correzione esatta, e termina con **Everything looks right.** o con il numero di cose da sistemare. Controlla ogni container e mostra le ultime righe del log di quelli che non sono in esecuzione, `config.env`, che `HOST` raggiunga questo server e che un proxy davanti a esso inoltri il nome host e `X-Forwarded-Proto`, il certificato quando `PROVISION_SSL` è attivo e lo spazio libero su disco. Chiede anche a OneUptime cosa vede di sé: PostgreSQL, ClickHouse e Valkey, le migrazioni, le code, la telemetria che ha accettato e poi perso e i momenti in cui non riceveva nell'ultimo giorno, la telemetria che rifiuta adesso perché il suo buffer su disco, o la memoria di Valkey, è quasi pieno, se gli orologi di PostgreSQL, ClickHouse e Valkey concordano con il suo, la versione e i passaggi di configurazione del server, come l'email e le sonde. Un controllo di OneUptime che non è stato possibile eseguire non viene mai contato come superato: uno la cui lettura è fallita, come una query andata oltre il tempo, è segnato con ! con il motivo, e finché uno di essi non ha potuto essere eseguito il doctor termina con quanti controlli del server non hanno trovato nulla e quanti non è stato possibile eseguire, mai con **Everything looks right.** Ognuno di questi controlli ha qualche secondo, così OneUptime risponde entro i 10 che il doctor attende: un database che accetta connessioni ma non risponde in tempo è segnato con ✗ come troppo lento, e un controllo andato oltre il tempo è segnato con ! come uno che non è stato possibile eseguire. Quando OneUptime non risponde affatto al doctor, come quando un database si blocca, anche questo è segnato con ✗, con il comando che mostra il log dell'app. Le righe segnate con • sono utili da sapere ma non sono un errore, e non vengono contate: quali prodotti sono disattivati su questo server, e dove è stato deciso, e i controlli che non è stato possibile eseguire perché un database di cui hanno bisogno non risponde. Un nome in `SERVER_PRODUCTS` che OneUptime non conosce è segnato con ! come da controllare. `npm start` termina con gli stessi controlli e dice solo cosa richiede attenzione. Il doctor avvisa anche quando Docker non si avvia al boot, quindi OneUptime non tornerebbe attivo dopo un riavvio, e segna con • un server su cui non può dirlo.

Quando un avvio fallisce, perché Docker Compose non è riuscito ad avviare un container o OneUptime non ha risposto in tempo, `npm start` esegue il doctor prima di fermarsi: l'ultima cosa sullo schermo è ciò che non va, con la correzione. Termina comunque con un errore, così si ferma anche uno script che esegue `npm start`. `npm run update` termina con `npm start`, quindi lo stesso vale per un aggiornamento.

Quando OneUptime non è pronto, il doctor chiede all'app cosa vede di sé dall'interno del suo container, così la risposta non dipende dall'ingress. Quando l'app non è in esecuzione, controlla invece ogni database dal suo container: se PostgreSQL accetta la `DATABASE_PASSWORD` di `config.env`, e se no perché, se Valkey risponde e quanto è pieno, e se ClickHouse risponde.

Lo spazio libero su disco viene controllato dove Docker tiene le sue immagini e, dall'interno del container di ogni database, sul disco su cui si trova il suo volume, così vengono controllati anche un volume su un altro disco e la macchina virtuale di Docker Desktop. Quando un disco è quasi pieno, la correzione è `npm run cleanup`, che rimuove le immagini delle release precedenti di OneUptime che nessun container usa, e mai un volume.

Un servizio in esecuzione adesso potrebbe essersi fermato e riavviato durante la notte. Quando un container si è riavviato nelle ultime 24 ore, il doctor dice quante volte, quando si è avviato l'ultima volta e come è terminata la sua ultima esecuzione, con le righe che ha stampato nel minuto precedente. Quando è stato terminato per aver esaurito la memoria, indica l'impostazione di `config.env` che ne dimensiona la memoria. Anche un servizio che usa più del 90% del limite di memoria del suo container merita un'occhiata, prima che venga terminato.

I servizi di OneUptime stessi - l'app, le sonde, il runner e l'ingress - dovrebbero eseguire tutti una stessa release. Quando non lo fanno, come una sonda rimasta sull'immagine di prima di `npm run pull`, o un `docker-compose.override.yml` che dà a un servizio un'immagine tutta sua, il doctor elenca l'immagine, la release e l'ID dell'immagine che ciascuno esegue, e dice se `npm start` li rimette a posto. Lo dice anche quando Docker Compose avvierebbe uno di essi su un'immagine diversa da quella che esegue: una scaricata dopo il suo avvio, o un altro `APP_TAG` in `config.env`.

Per vedere anche gli errori recenti di ogni servizio, ciascuno con il nome del servizio:

```bash
npm run doctor -- --logs
```

Mostra gli errori dell'ultima ora, ciascuno con la sua ora. Per leggere più indietro, aggiungi di quanto, come `--since 6h` o `--since 2d`, o una data, come `--since 2026-12-01`. Un messaggio di errore di OneUptime che fornisce un riferimento indica il comando che lo trova, con il riferimento già inserito. Stampa ogni riga che contiene il riferimento, con le righe che il suo servizio ha registrato subito prima e dopo, delle ultime 24 ore a meno che `--since` non dica altro:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

Per lasciare che il doctor applichi le correzioni che può fare in sicurezza, eseguilo con `--fix`:

```bash
npm run doctor -- --fix
```

Prima corregge `config.env` come farebbe `npm start`: una chiave o una password di un datastore ancora al segnaposto di `config.example.env` riceve un valore casuale tutto suo. Conserva il vecchio file come `config.env.bak-<date>-<time>` e scrive quello nuovo per intero o per niente, così un disco pieno non lo lascia mai scritto a metà. Dopo i suoi controlli indica ogni altra correzione che può fare, con il suo comando, e la applica solo quando rispondi di sì:

- avviare un servizio che si è fermato, o che non ha un container;
- ricreare i servizi che usano un valore che ha cambiato in `config.env`;
- puntare le sonde incluse all'ingress, quando chiamano una porta su cui non è pubblicato;
- quando un disco è quasi pieno, rimuovere le immagini delle versioni precedenti di OneUptime che nessun container usa.

In uno script, `npm run doctor -- --fix --yes` le fa tutte senza chiedere. `--fix` non cambia mai `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` o `SERVER_PRODUCTS`, non rimuove mai un volume né alcun dato, non esegue, salta o annulla mai una migrazione, non porta mai OneUptime a una versione precedente, e non passa mai al profilo a bassa RAM né lo lascia. Per queste cose dice cosa fare.

Termina con il codice `1` quando qualcosa segnato con ✗ va sistemato, così uno script può eseguirlo. L'Admin Dashboard mostra cosa vede OneUptime di sé in cima a **Integrità di OneUptime**, e su Kubernetes lo stampa `HelmChart/Public/diagnose.sh`, che poi controlla l'indirizzo che le persone aprono e il suo certificato. Ogni riga che OneUptime scrive nei suoi log inizia con l'ora in cui è stata scritta, in UTC, e il suo livello. Una riga scritta mentre risponde a una richiesta riporta anche il riferimento di quella richiesta, lo stesso che un messaggio di errore mostra alla persona la cui richiesta è fallita: cercalo nei log per trovare ogni riga di quella richiesta.

### Leggilo da uno script

Per uno script, un controllo pianificato o un ticket di supporto, il doctor stampa la sua esecuzione come un unico documento JSON, e termina con lo stesso codice con cui terminerebbe senza:

```bash
npm run --silent doctor -- --json
```

`--silent` tiene fuori dall'output le prime righe di npm stesso. Il documento segue `Scripts/Install/DoctorReport.schema.json` nella cartella `oneuptime`:

| Campo | Cosa contiene |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` per `diagnose.sh` su Kubernetes, o `quickstart-doctor` per il doctor dell'avvio rapido autonomo. |
| `version` | La versione che OneUptime ha detto di eseguire, o `null` quando non ha risposto. |
| `checkedAt` | Quando è stato eseguito il doctor, in UTC. |
| `target` | Cosa ha controllato: `kind` (`docker-compose`, `docker-compose-quickstart` o `kubernetes`), con la cartella e `HOST`, oppure il contesto, il namespace, la release e l'host. |
| `findings` | Ogni risultato: il suo `id`, il suo `level` (`fix`, `warn`, `note` o `ok`), la sua `source` (`server` per ciò che OneUptime ha trovato di sé, `host` per i controlli del doctor stesso), il suo `component`, il suo `title`, la sua `fix` (o `null`) e i suoi `details`. |
| `skipped` | Ogni controllo che non è stato possibile eseguire, con il motivo: il suo `id`, `source`, `component`, `title` e `fix`. |
| `summary` | La riga con cui termina il doctor. |
| `exitCode` | `0`, `1` o `2`: il codice con cui termina. |

L'`id` di ogni risultato, come `disk-low` o `setup-email`, resta lo stesso da una versione all'altra, qualunque cosa dicano le sue parole, quindi confronta quello, mai `title`. I risultati di OneUptime stesso mantengono l'id che OneUptime dà loro. Finché `schemaVersion` è `1`, possono essere aggiunti campi e id, e nessuno viene rinominato o rimosso.

Per un job cron che deve inviare un'email solo quando qualcosa non va:

```bash
npm run --silent doctor -- --quiet
```

Non stampa nulla quando va tutto bene, e altrimenti ciò che richiede attenzione, dal più grave, ciascuno con la sua soluzione. `--fix` non viene eseguito con `--json` o `--quiet`, perché chiede prima di ogni correzione, e nemmeno `--bundle`, il cui archivio contiene il rapporto che quelli non stampano. Su Kubernetes, `diagnose.sh --json` e `diagnose.sh --quiet` fanno lo stesso, e sull'avvio rapido autonomo lo fa il suo doctor, con `-T` così Docker Compose non gli dà un terminale: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## Sorvegliare OneUptime dall'esterno

OneUptime avvisa i suoi amministratori principali quando le sue email, le sue sonde o i suoi database non funzionano, ma lo fa dall'interno. Quando il server si ferma, o si fermano PostgreSQL, Valkey o i worker in background, nulla al suo interno può avvisare nessuno. Quindi sorveglialo anche da qualche altra parte: da OneUptime Cloud, da un secondo OneUptime, o da qualsiasi servizio di uptime.

### Invia un heartbeat

Un heartbeat è una richiesta che OneUptime invia ogni minuto finché sta bene: PostgreSQL, ClickHouse e Valkey rispondono, e un server prende i suoi job in background. Quando uno di essi si ferma, si fermano anche le richieste, e chi le sorveglia viene avvisato.

1. Su OneUptime Cloud o su un altro OneUptime, [crea un monitor di richieste in arrivo](/docs/monitor/incoming-request-monitor#creare-un-monitor-di-richieste-in-arrivo) che va offline quando non arriva alcuna richiesta, come in [Avvisare quando i ping si fermano](/docs/monitor/incoming-request-monitor#segnare-offline-se-non-arriva-un-heartbeat-in-10-minuti-un-interruttore-a-uomo-morto). Copia il suo URL di heartbeat.
2. Metti l'URL in `config.env`:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Esegui `npm start`.

Sull'avvio rapido autonomo, metti la stessa riga nel file `.env` accanto a `compose.quickstart.yml`, ed esegui di nuovo `docker compose -f compose.quickstart.yml up -d`.

Ogni richiesta è un POST della versione di OneUptime che il server esegue, e nient'altro. La parte superiore di **Integrità di OneUptime** nell'Admin Dashboard mostra quando è stata inviata l'ultima e cosa ha risposto l'URL. Con `SELF_HEARTBEAT_URL` vuoto, OneUptime non ne invia nessuna.

Se il progetto del monitor [richiede un segreto a ogni richiesta](/docs/monitor/incoming-request-monitor#richiedere-un-segreto-a-ogni-richiesta), o se un altro servizio chiede un token bearer, imposta anche quel segreto:

```bash title="config.env"
SELF_HEARTBEAT_SECRET=YOUR_SECRET
```

Ogni richiesta lo porta allora, come `Authorization: Bearer`, e nessun altro indirizzo lo riceve. Senza segreto, o con uno sbagliato, un progetto del genere risponde `401`, e **Integrità di OneUptime** lo segnala.

### Controlla il suo indirizzo

`https://<HOST>/status/health` risponde `200` finché niente in **Integrità di OneUptime** va sistemato, e `503` finché qualcosa va sistemato, o finché OneUptime non può dirlo. Non richiede l'accesso, quindi non dice altro che `ok`, `degraded` o `unknown`. Punta un monitor HTTP su di esso. Per sorvegliare una parte alla volta:

| Indirizzo | Risponde `200` finché |
| --- | --- |
| `/status/health` | Niente in **Integrità di OneUptime** va sistemato. |
| `/status/ready` | L'app è pronta, e raggiunge PostgreSQL. |
| `/status/database` | PostgreSQL risponde. |
| `/status/global-cache` | Valkey risponde, o OneUptime funziona senza. |
| `/status/analytics-database` | ClickHouse risponde. |

Un indirizzo risponde solo finché risponde il server: quando l'intero server è fermo, solo il silenzio dell'heartbeat lo dice. Usali entrambi.

I job in background di OneUptime controllano ogni 5 minuti cosa vede di sé, e conservano ciò che trovano per 90 giorni. **Integrità di OneUptime** mostra l'ultimo controllo, con da quando ogni problema è presente e cosa si è risolto nelle ultime 24 ore, e la sua pagina Cronologia mostra gli ultimi 30 giorni: quando ogni problema è iniziato, quando si è risolto, e la quota giornaliera di controlli che non hanno trovato nulla da sistemare. La Cronologia mostra anche cosa è cambiato sul server: ogni processo `app` o `worker` che si è avviato, con la versione che esegue, ogni cambio di versione, ogni esecuzione delle migrazioni, e ogni salvataggio delle impostazioni del server, con i nomi delle impostazioni e chi le ha salvate, mai i loro valori. Un problema iniziato entro 2 ore da un cambio di versione, da una modifica delle impostazioni o da un'esecuzione delle migrazioni viene mostrato insieme a essa. Se l'ultimo controllo ha più di 15 minuti, entrambe le pagine lo dicono: controlla che il servizio `app`, o il servizio `worker` dell'overlay di scala, sia in esecuzione. Ricontrolla sulla pagina, `npm run doctor` e `diagnose.sh` controllano sempre subito.

All'avvio, l'app aspetta PostgreSQL finché risponde, invece di riavviarsi. ClickHouse e, se ne usa uno, Valkey hanno alcuni secondi per rispondere. Poi si avvia senza: i monitor, gli incidenti e gli avvisi di reperibilità continuano, e `/status/ready` e **Integrità di OneUptime** dicono quale manca. A ogni nuovo tentativo, il suo log dice quale aspetta, perché e cosa controllare. Il doctor mostra la stessa causa:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Correggi ciò che la riga indica, poi esegui `npm start`. Per far fermare invece l'app dopo un certo tempo, imposta `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `config.env` a quel tempo in millisecondi.

Un errore che il codice dell'app non gestisce (un panic) termina la richiesta o il job in cui è avvenuto, e l'app continua a funzionare: alla richiesta si risponde con un errore e il job viene ritentato come ogni job fallito. Solo quando termina una parte di cui l'app non può fare a meno, come quella che prende i job in coda, l'app completa ciò che può per un massimo di 10 secondi ed esce con codice 1, e Docker la riavvia. Il suo log contiene una riga con `panicked at` che dice in quale punto del codice è avvenuto l'errore. `npm run doctor -- --logs` la mostra.

## Risoluzione dei problemi

Inizia da `npm run doctor`: indica la maggior parte dei problemi qui sotto, con la loro correzione.

Quando chiedi aiuto, in una issue di GitHub o su [oneuptime.com/support](https://oneuptime.com/support), allega l'unico archivio che `npm run doctor -- --bundle` scrive nella cartella `oneuptime`, `oneuptime-support-<host>-<UTC time>.tar.gz`. Contiene ciò che dice il doctor, `docker compose ps`, lo stato di ogni container da `docker inspect`, le ultime 1.000 righe del log di ogni servizio, `config.env` con il valore di ogni segreto sostituito da `[redacted]`, e le versioni di OneUptime, di Docker e delle immagini; quando OneUptime risponde, anche il suo pacchetto di supporto e i suoi controlli. Viene scritto anche mentre OneUptime è inattivo, solo tu puoi leggerlo, e non viene inviato da nessuna parte: lo alleghi tu. I log possono comunque nominare i tuoi utenti e ciò che monitorano, quindi leggilo prima di condividerlo.

:::details npm start si ferma prima di avviare OneUptime
`npm start` controlla prima il server e si ferma davanti a tutto ciò che impedirebbe a OneUptime di funzionare: Docker o il suo plugin Compose mancante, Docker fermo o fuori dalla portata del tuo utente, una porta occupata da un altro programma, o un `HOST` che nessun browser può aprire. Ogni riga segnata con ✗ dice cosa cambiare. Correggilo, poi esegui di nuovo `npm start`. Se un controllo sbaglia sul tuo server, avvia senza i controlli:

```bash
ONEUPTIME_SKIP_PREFLIGHT=true npm start
```
:::

:::details Docker dice "permission denied" quando esegui npm start
Il tuo utente non raggiunge il daemon di Docker. Aggiungilo al gruppo `docker`, poi esci e rientra:

```bash
sudo usermod -aG docker $USER
```
:::

:::details L'ingress non parte perché la porta 80 o 443 è occupata
Un altro programma sul server, spesso un web server, occupa la porta. `npm start` controlla le porte prima di avviare qualsiasi cosa, e nomina il container che ne occupa una quando lo esegue Docker. Ferma quel programma, oppure sposta l'ingress su altre porte e metti il programma davanti a OneUptime come descritto in [Usare il tuo reverse proxy](#usare-il-tuo-reverse-proxy).
:::

:::details npm start termina con "Maximum retries reached"
`npm start` esegue il doctor quando termina in questo modo, e stampa ciò che trova sotto il messaggio: il servizio che non è pronto, le ultime righe del suo log e la correzione. Per eseguirlo di nuovo, nella cartella `oneuptime`:

```bash
npm run doctor
```

Il controllo con cui termina `npm start` si è arreso prima che OneUptime rispondesse. Il primo avvio può durare più di quanto il controllo aspetti, mentre si scaricano le immagini e si creano i database. Lo stesso può accadere con un aggiornamento, mentre vengono eseguite le migrazioni del database: il log dell'app dice quale è in esecuzione, ogni 30 secondi finché una dura a lungo, e se attende un lock. Lasciala finire, perché riavviare OneUptime annulla la migrazione in corso e l'avvio successivo la esegue di nuovo. Guarda cosa è in esecuzione e leggi i log:

```bash
npm run ps
npm run logs
```

Quando ogni container è in esecuzione, ripeti il controllo con `npm run status-check`. Controlla l'ingress dove lo pubblica `ONEUPTIME_HTTP_PORT`, con indirizzo e porta, come `127.0.0.1:8080`, e con il nome host `localhost`, come farebbe un browser sul server. Con `PROVISION_SSL=true` controlla anche `HOST` in HTTPS, dove `STATUS_PAGE_HTTPS_PORT` pubblica l'ingress.
:::

:::details Il browser mostra "OneUptime non è configurato per questo indirizzo"
Hai aperto OneUptime a un indirizzo diverso dal suo `HOST`, per esempio l'indirizzo IP del server mentre `HOST` è ancora `localhost`. La pagina mostra la riga `HOST` per l'indirizzo che hai aperto, con un pulsante che la copia: metti quella riga in `config.env`, poi esegui `npm start`. Se hai aperto l'indirizzo in `HOST` e la pagina dice che il tuo proxy non l'ha passato, imposta il proxy perché inoltri il nome host richiesto dal browser: Caddy lo fa per impostazione predefinita, Nginx con `proxy_set_header Host $host;` e Apache con `ProxyPreserveHost On`.
:::

:::details Alcune pagine si caricano, ma gli aggiornamenti in tempo reale o gli upload falliscono
Apri OneUptime all'indirizzo in `HOST`. L'ingress instrada le richieste in base al nome host: solo `HOST` e `localhost` raggiungono l'intera applicazione, e qualsiasi altro nome, come l'indirizzo IP del server, viene trattato come dominio di una pagina di stato. Imposta `HOST` sul nome che si usa, poi esegui `npm start`.
:::

:::details La registrazione o l'accesso fallisce con "Page not found"
La pagina di registrazione si carica, ma la registrazione fallisce con `Page not found - /identity/signup` e l'accesso con `Page not found - /identity/login`. La richiesta ha raggiunto OneUptime con un nome host diverso da `HOST`, quindi l'ingress l'ha instradata come il dominio personalizzato di una pagina di stato, dove la registrazione e l'accesso di OneUptime non sono serviti. Controlla entrambe le cose:

- `HOST` è l'indirizzo che le persone aprono, con la sua porta se ne usano una, come `oneuptime.example.com:8080`. Esegui `npm start` dopo averlo cambiato.
- Un proxy davanti a OneUptime inoltra il nome host richiesto dal browser. Caddy lo fa per impostazione predefinita, Nginx con `proxy_set_header Host $host;` come in [Usare il tuo reverse proxy](#usare-il-tuo-reverse-proxy), e Apache con `ProxyPreserveHost On`.
:::

:::details Il browser avvisa del certificato dopo che hai impostato PROVISION_SSL
Finché Let's Encrypt non emette il certificato, l'ingress serve un certificato autofirmato temporaneo. Se l'avviso resta per più di qualche minuto, controlla che:

- `HOST` sia un nome di dominio, non un indirizzo IP né `localhost`.
- Il record DNS del dominio punti a questo server.
- La porta 80 sia raggiungibile da Internet, così Let's Encrypt può validare il dominio.

Quando un ordine fallisce, l'app registra un errore che inizia con `CoreSSL:EnsurePrimaryHostCertificate`, seguito sulla stessa riga dal motivo indicato da Let's Encrypt e da cosa fare:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details La sonda inclusa risulta Disconnesso dopo che hai spostato la porta dell'ingress
L'Admin Dashboard elenca la sonda in **Impostazioni > Condiviso con tutti i progetti > Sonde globali**. Raggiunge OneUptime su `GLOBAL_PROBE_1_ONEUPTIME_URL`, che per impostazione predefinita è `http://localhost` (porta 80). `npm start` lo sposta sulla porta dell'ingress finché punta a `localhost`. Se lo hai impostato su un altro indirizzo, o hai avviato OneUptime con la Docker CLI, impostalo sulla nuova porta dell'ingress, per esempio `http://localhost:8080`, e riavvia OneUptime.
:::

:::details Integrità di OneUptime dice che le query di PostgreSQL attendono un lock
**Integrità di OneUptime** conta le query che hanno atteso più di 30 secondi un lock, e indica la sessione che lo tiene: il suo ID di processo, l'applicazione, l'utente, l'indirizzo e lo stato, come `pid 4123 (psql, postgres@10.0.0.5, idle in transaction)`. Cinque attese del genere sono qualcosa da sistemare, e una che ha atteso più di 5 minuti merita un'occhiata. Un'attesa per uno degli advisory lock di OneUptime stesso non conta mai: una replica ne attende uno mentre un'altra esegue le migrazioni, e le scritture soggette ai limiti di un progetto si alternano di proposito.

La causa abituale è una sessione rimasta in una transazione, come un `psql` lasciato aperto dopo `BEGIN`. Terminala con l'ID di processo indicato dal risultato. La sua transazione aperta viene annullata:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Non terminare mai una sessione che esegue una migrazione: il risultato dice quando la sessione che tiene il lock ne esegue una di OneUptime, e le query riprendono quando ha finito.
:::

:::details Integrità di OneUptime dice che una transazione di PostgreSQL è aperta da ore
Le sessioni di OneUptime stesso non possono tenere aperta a lungo una transazione. Un altro client del suo database sì: un `psql` lasciato aperto dopo `BEGIN`, un `pg_dump` lungo, uno strumento di reportistica, una transazione preparata di cui nessuno ha fatto il commit, o uno slot di replica il cui standby o consumatore è rimasto indietro. Il vacuum non può rimuovere una riga che una transazione del genere potrebbe ancora vedere, quindi le tabelle e i loro indici crescono e le query rallentano.

**Integrità di OneUptime** indica ciò che ha tenuto aperta una transazione per più di un'ora: la sessione, con il suo ID di processo, l'applicazione, l'utente, l'indirizzo e lo stato; la transazione preparata, con il suo gid; oppure lo slot di replica. Oltre le 6 ore, o quando trattiene il vacuum di più di 100 milioni di ID di transazione, è qualcosa da sistemare. Un backup o un ripristino, come il `pg_dump` di `npm run backup`, viene indicato come tale: lascialo finire a meno che non sia bloccato. Non terminare mai una sessione che esegue una migrazione di OneUptime.

Termina una sessione con l'ID di processo indicato dal risultato. La sua transazione aperta viene annullata:

```bash
echo "SELECT pg_terminate_backend(4123);" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Integrità di OneUptime indica anche una tabella con più di un milione di righe morte, oltre un quinto delle sue righe vive, che il vacuum non pulisce da un giorno. Quando più nulla trattiene il vacuum, esegui il vacuum della tabella indicata dal risultato:

```bash
echo 'VACUUM (VERBOSE, ANALYZE) public."MonitorProbe";' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Se succede di nuovo, controlla che l'autovacuum sia attivo, per PostgreSQL e per quella tabella.
:::

:::details Integrità di OneUptime dice che PostgreSQL, ClickHouse o Valkey non risponde
**Integrità di OneUptime** dice perché, con la prima riga dell'errore: la connessione è stata rifiutata, il nome host non si risolve, TLS è fallito, l'autenticazione è fallita, il database non esiste, il datastore ha tutti i client che consente, si sta ancora avviando, oppure non riesce a scrivere sul suo disco. La correzione indica le impostazioni di `config.env` da cambiare, come `DATABASE_PASSWORD` per una password di PostgreSQL sbagliata, poi `npm start`. Una password o una stringa di connessione nell'errore non viene mai mostrata.

PostgreSQL può rispondere mentre le query di OneUptime falliscono: ogni connessione del pool di OneUptime è occupata, da query lente o bloccate, quindi ogni query ne attende una e fallisce. Integrità di OneUptime apre allora una connessione tutta sua, fuori dal pool, e dice che il pool è pieno mentre PostgreSQL risponde. Le sue attese di lock e le transazioni lunghe di PostgreSQL indicano le sessioni che intralciano: termina prima quelle. Un pool che era pieno all'inizio e alla fine del controllo, con query in attesa, merita un'occhiata anche mentre le sue query passano ancora.

Il pool di ogni container tiene `DATABASE_MAX_OPEN_CONNECTIONS` connessioni, 50 per impostazione predefinita. Se OneUptime ne ha bisogno di più, aumentalo in `config.env` entro il `max_connections` di PostgreSQL (`POSTGRES_MAX_CONNECTIONS`, 500 per impostazione predefinita), con spazio per il pool di ogni container, poi esegui `npm start`.
:::

:::details Il disco di PostgreSQL si sta riempiendo
Il PostgreSQL incluso conserva i suoi dati nel volume `postgres`, sul disco del server stesso, che il controllo del disco di ClickHouse sorveglia già. Quando PostgreSQL ha un disco tutto suo, imposta `POSTGRES_VOLUME_SIZE_BYTES` in `config.env` sulla sua dimensione (`500G`, `500Gi`, o byte) ed esegui `npm start`: **Integrità di OneUptime** dice allora quanto è pieno, contando ogni database e il WAL, da guardare dall'80% di utilizzo e da sistemare dal 90%, e anche **Integrità > Capacità** invia un'email agli amministratori principali. Impostalo di nuovo quando ingrandisci il disco.

Uno slot di replica che nessuno usa - uno standby rimosso, uno strumento di backup o di change data capture che si è fermato - conserva ogni segmento WAL da quando è stato usato l'ultima volta. Integrità di OneUptime ne indica uno che conserva più di 1 GB, con il comando che lo elimina. Eliminalo solo quando non serve più a nulla:

```bash
echo "SELECT pg_drop_replication_slot('old_standby');" | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d "$DATABASE_NAME"'
```

Quando PostgreSQL rifiuta una scrittura perché il suo disco è pieno, Integrità di OneUptime lo segnala per 10 minuti dopo l'ultima, che la dimensione sia impostata o no, e, quando PostgreSQL non risponde più, dice che lo ha fermato il suo disco.
:::

:::details Ti servono le righe DEBUG di un servizio
Nell'Admin Dashboard, apri **Integrità di OneUptime > Log di diagnostica** e alza il livello di log di un servizio: l'app, il worker (insieme ai worker critici), il telemetry writer, le sonde globali o il Runner globale. Scegli un livello e per quanto tempo: 15 minuti, 1 ora o 4 ore. Nulla si riavvia, quindi ciò che stai analizzando resta com'è. L'app, il worker e il telemetry writer registrano a quel livello entro 10 secondi; le sonde incluse e il Runner globale lo fanno dal loro check-in successivo, entro un minuto. Ognuno torna da sé a `LOG_LEVEL` quando il tempo è scaduto, o quando scegli **Torna subito a LOG_LEVEL**. **Log di integrità** registra chi ha alzato quale livello, e quando è tornato indietro. Le righe DEBUG possono contenere dati sensibili, quindi alza il livello solo per il tempo che ti serve.

Per tenere un servizio a un livello tutto suo, imposta la sua variabile in `config.env` ed esegui `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` o `GLOBAL_RUNNER_LOG_LEVEL`, e con `docker-compose.scale.yml`, `WORKER_LOG_LEVEL`, `CRITICAL_WORKER_LOG_LEVEL` e `TELEMETRY_WRITER_LOG_LEVEL`. Se vuota, ognuna segue `LOG_LEVEL`.
:::

:::details Un messaggio di errore indica un riferimento
Il riferimento, come `1a2b3c4d`, è l'inizio dell'id della richiesta fallita, e la risposta di OneUptime a quella richiesta indica l'id completo nella sua intestazione `X-Request-Id`. L'ingress e l'app scrivono entrambi l'id sulle loro righe della richiesta: l'ingress alla fine della sua riga di accesso, come `req=` seguito dall'id, e l'app dopo l'ora e il livello di ogni riga che scrive mentre risponde, come `[ref 1a2b3c4d]`. Per una richiesta fallita l'app scrive anche una riga che dice quale richiesta era e cosa è andato storto, quindi una ricerca del riferimento in entrambi i log mostra cosa è fallito e perché:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i 1a2b3c4d
```

Con `LOG_FORMAT=json`, ogni riga dell'app contiene il riferimento nel suo campo `reference`, e l'id completo in `requestId`.

Un proxy davanti a OneUptime può inviare un id tutto suo in `X-Request-Id`, così che i suoi log indichino la stessa richiesta. OneUptime mantiene un id che inizia con otto cifre esadecimali e prosegue con fino a 120 tra lettere, cifre, punti, trattini, trattini bassi o due punti, come un UUID, e sostituisce qualsiasi altro id con uno suo.
:::

## Passi successivi

:::cards
- [Completare la configurazione del server](/docs/installation/self-hosting-guide#completare-la-configurazione-del-server): L'email, poi SMS e chiamate, ciascuno con una prova.
- [Guida rapida](/docs/introduction/quickstart): Il tuo primo monitor, la prima policy di reperibilità e la prima pagina di stato.
- [Aggiornamento di OneUptime](/docs/installation/upgrading): Cosa ti chiede ogni versione major.
- [Architettura self-hosted](/docs/self-hosted/architecture): Come si incastrano i componenti.
:::
