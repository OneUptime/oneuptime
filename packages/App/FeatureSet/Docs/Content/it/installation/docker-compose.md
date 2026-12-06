# Docker Compose

Esegui un'istanza OneUptime completa e gratuita su un unico server Linux con Docker Compose. Questa pagina ti porta da un server appena creato a un'istanza funzionante, poi tratta HTTPS, l'hardening per la produzione, i backup, gli aggiornamenti e la rimozione. Per lavorare invece sul codice di OneUptime, vedi [Sviluppo locale](/docs/installation/local-development).

:::cards
- [Installare OneUptime](#installare-oneuptime): Da un server appena creato al tuo primo account, in cinque passi.
- [Configurare HTTPS](#configurare-https): Lascia che OneUptime ottenga un certificato, o metti davanti il tuo proxy.
- [Checklist per la produzione](#checklist-per-la-produzione): Cosa sistemare prima che arrivi il traffico reale.
- [Aggiornare OneUptime](#aggiornare-oneuptime): Passa all'ultima release.
:::

## Come funziona

Docker Compose esegue ogni parte di OneUptime come container sul tuo server. Tutto il traffico entra dal container `ingress`, che lo instrada verso l'`app`. L'app conserva i suoi dati in PostgreSQL, ClickHouse e Valkey. Una sonda inclusa esegue i controlli dei tuoi monitor e riporta i risultati tramite l'ingress.

```mermaid title="Il deployment con Docker Compose"
flowchart TB
    Users["Utenti<br/>e agent"]
    Proxy["Il tuo<br/>reverse<br/>proxy,<br/>facoltativo"]
    Targets["Siti che<br/>monitori"]
    subgraph Server["Il tuo server"]
        Ingress["ingress"]
        App["app"]
        Probe["probe-1"]
        Runner["global-runner"]
        subgraph Data["Datastore"]
            direction LR
            PG[("postgres")]
            CH[("clickhouse")]
            VK[("valkey")]
        end
    end
    Users -->|HTTPS| Proxy
    Proxy -->|HTTP| Ingress
    Users -.->|"senza proxy"| Ingress
    Ingress --> App
    App --> PG
    App --> CH
    App --> VK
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
| `global-runner` | `oneuptime/runner` | Il Runner globale incluso, che esegue i passaggi JavaScript dei runbook e le correzioni del codice di OneUptime AI per ogni progetto. |
| `postgres` | `postgres:17` | Configurazione e stato: monitor, incidenti, utenti. Conservati nel volume `postgres`. |
| `clickhouse` | `clickhouse/clickhouse-server:26.7.38.18` | Telemetria: log, metriche, trace ed eccezioni. Conservata nel volume `clickhouse`. |
| `valkey` | `valkey/valkey:9.1-alpine` | Cache e code. Non conserva nulla su disco, a meno che tu non imposti `VALKEY_APPEND_ONLY=yes`, che mantiene i job in coda e la telemetria già accettata nel volume `valkey` anche dopo un riavvio. |

A new install runs `postgres:17`: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION` runs `postgres:15` until `npm run upgrade-postgres` moves it to PostgreSQL 17 and the `postgres-17` volume, as [Move PostgreSQL to a newer major version](#move-postgresql-to-a-newer-major-version) describes. The standalone quickstart runs `postgres:15`.

> [!NOTE]
> Il servizio `valkey` esegue [Valkey](https://valkey.io), il fork con licenza BSD di Redis 7.2, configurato tramite le impostazioni `VALKEY_*` in `config.env`. Va bene qualsiasi server che parli il protocollo Redis: punta `VALKEY_HOST` a un Redis gestito se preferisci. Fino alla 13.0.0 queste impostazioni si chiamavano `REDIS_*`; i vecchi nomi vengono ancora letti, il container risponde ancora al nome host `redis` e `npm run update` non li riscrive, quindi un `config.env` più vecchio non richiede modifiche.

Per la produzione su larga scala, o quando ti serve l'alta disponibilità, usa invece il [chart Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) su Kubernetes: Docker Compose esegue una sola copia di ogni servizio su un unico server. See [Move OneUptime](/docs/installation/move) to carry an installation over, with its data and its keys.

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

Docker keeps OneUptime's databases under its data root, `/var/lib/docker`, on the system disk unless you move it. When the server's large disk is another one, see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk) before the first start.

Ti servono anche:

- **Docker** con il plugin **Docker Compose v2** (il comando `docker compose`).
- **Git**, per scaricare OneUptime.
- **Node.js e npm**, che eseguono gli script `npm start` e `npm run update` che avvolgono Docker Compose.
- **Porte 80 e 443** libere sul server. La tabella qui sotto elenca ogni porta che OneUptime usa sull'host.

| Porta dell'host | Usata da | Impostazione | A cosa serve |
| --- | --- | --- | --- |
| 80 | `ingress` | `ONEUPTIME_HTTP_PORT` | La dashboard, l'API, l'ingestione della telemetria e la validazione di Let's Encrypt. |
| 443 | `ingress` | `STATUS_PAGE_HTTPS_PORT` | HTTPS per la tua istanza quando OneUptime gestisce il certificato, e per le pagine di stato e le dashboard su domini personalizzati. |
| 5400 | `postgres` | `DATABASE_PUBLISHED_PORT` | Permette a `npm run backup` e a `restore.sh` di raggiungere PostgreSQL dal server stesso. È pubblicata solo su `127.0.0.1`. |
| 3874 | `probe-1` | `GLOBAL_PROBE_1_PORT` | Il server proprio della sonda. Niente fuori dal server ne ha bisogno. |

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

On a server with systemd, the installer also has Docker start at every boot (`systemctl enable docker`), so OneUptime comes back after a reboot.

Questo è il modo di eseguire OneUptime in produzione: il programma di installazione prepara l'[installazione completa dal repository](#installazione-completa-dal-repository) qui sotto, che `npm run update`, `npm run backup`, `npm run restore` e `npm run doctor` mantengono in funzione. L'[avvio rapido autonomo](#avvio-rapido-autonomo-senza-clonazione-senza-nodejs) serve per provare OneUptime.

### Avvio rapido autonomo (senza clonazione, senza Node.js)

L'avvio rapido esegue OneUptime da un solo file, per provarlo: per un server su cui fai affidamento, usa il programma di installazione qui sopra. L'avvio rapido non ha nessuno degli strumenti dell'installazione completa:

- `npm run update`, che aggiunge le nuove impostazioni, applica i valori predefiniti cambiati e si ferma prima che un aggiornamento salti una versione principale: [Aggiornare l'avvio rapido](#aggiornare-lavvio-rapido) scarica invece di nuovo il file.
- `npm run backup` e `npm run restore`, e ciò che Configurazione del server nell'Admin Dashboard mostra dei loro backup: [Fare il backup dell'avvio rapido](#fare-il-backup-dellavvio-rapido) lo fa a mano.
- `npm run doctor`, e i controlli che `npm start` esegue prima e dopo aver avviato OneUptime.
- Limiti di memoria dimensionati sul server: con meno di 16 GB di memoria, impostali tu in `.env`, come mostra l'intestazione del file.
- Gli overlay low-RAM e scale, il ClamAV incluso e il file append-only di Valkey (`VALKEY_APPEND_ONLY`).

Se disponi già di Docker con il plugin Compose v2 e vuoi avviare OneUptime senza clonare il repository né installare Node.js sull'host, scarica il file autonomo `compose.quickstart.yml`, con accanto il profilo seccomp della sonda, e avvialo in quella cartella:

```bash
curl -fsSLO https://oneuptime.com/compose.quickstart.yml -O https://oneuptime.com/compose.quickstart.seccomp.json
docker compose -f compose.quickstart.yml up -d
```

Al primo avvio, `init-secrets` genera segreti casuali a 256 bit in volumi Docker persistenti così che i riavvii li riutilizzino automaticamente, e la configurazione di ClickHouse è incorporata direttamente nel file Compose. La sonda esegue i browser dei tuoi monitor sintetici isolati come nell'installazione completa, con il profilo seccomp in `compose.quickstart.seccomp.json`: tienilo nella stessa cartella, altrimenti l'avvio si ferma prima di cambiare qualcosa.

Per impostare un `HOST` personalizzato, HTTPS, porte, l'email o i tuoi segreti, posiziona un normale file `.env` accanto a `compose.quickstart.yml` ed esegui di nuovo `docker compose -f compose.quickstart.yml up -d`. Ogni impostazione che [`config.example.env`](https://github.com/OneUptime/oneuptime/blob/release/config.example.env) prevede per l'app, l'ingress, la sonda e il runner funziona lì, con lo stesso valore predefinito dell'installazione completa. Metti tra apici singoli un valore che contiene un `$` o un `#`, come `GLOBAL_EMAIL_SMTP_PASSWORD='p@ss$word #1'`: senza, Compose legge il `$` come l'inizio di una variabile e il `#` come l'inizio di un commento.

Then create the admin account with the sign-up link the app writes to its log once it is up: only that link, which holds the server's setup token, can create the first account. This finds it:

```bash
docker compose -f compose.quickstart.yml logs app | grep "Create the admin account at"
```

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
:::

`npm start` controlla prima il server: Docker, la memoria, lo spazio su disco, le porte che OneUptime usa e `HOST`. Si ferma davanti a tutto ciò che impedirebbe a OneUptime di funzionare, e dice cosa cambiare. Poi dà a ogni secret segnaposto di `config.env` un valore casuale proprio, avvia OneUptime e attende che ogni parte risponda. Il primo avvio richiede diversi minuti, mentre Docker scarica le immagini e OneUptime crea i suoi database. Termina con **OneUptime is up!** e l'indirizzo da aprire.

### Crea il primo account

Open the sign-up link `npm start` prints after **OneUptime is up!**, such as `http://localhost/accounts/register?setup=...`, and sign up. Il primo account di una nuova istanza ne diventa l'amministratore principale, che può aprire l'Admin Dashboard su `/admin`. Only a link that holds the server's setup token, `ONEUPTIME_SETUP_TOKEN` in `config.env`, can create that account: a sign-up without it is refused, so nobody who finds your server first can make themselves its admin. `npm run status-check` prints the link again. Once the server has an account, the token is not used.

To create the account without a browser, set `ONEUPTIME_FIRST_ADMIN_EMAIL` and `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 to 100 characters) in `config.env` before the first start: OneUptime creates the account as it starts, and you can then delete the password from `config.env`. The installer at `https://oneuptime.com/install.sh` asks for them.

Chiunque possa raggiungere la pagina può registrarsi dopo di te. Per impedirlo, apri l'Admin Dashboard, vai in **Impostazioni > Autenticazione** e disattiva **Consenti la registrazione**. Le persone che inviti in un progetto possono comunque creare il proprio account. To have sign-up off from the first start, set `DISABLE_SIGNUP=true` in `config.env` before it: OneUptime reads it once, while the server is new, and the switch decides from then on.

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
| `ONEUPTIME_SETUP_TOKEN` | Creating a new server's first account, its admin: only a sign-up link that holds it can. Not used once the server has an account. |

> [!IMPORTANT]
> Keep the secrets once OneUptime has started. PostgreSQL takes its password only when it creates its database, and changing `ENCRYPTION_SECRET` alone later makes every value encrypted with the old one unreadable: rotate it with `npm run rotate-encryption-secret` instead, which encrypts every stored value again with the new key. That is why `npm start` sets `DATABASE_PASSWORD` and `ENCRYPTION_SECRET` only on a new install, before PostgreSQL creates its database.

Con la Docker CLI, sostituisci tu i segnaposto prima del primo avvio:

```bash
while grep -q "please-change-this-to-random-value" config.env; do
  sed -i "0,/please-change-this-to-random-value/{s/please-change-this-to-random-value/$(openssl rand -hex 32)/}" config.env
done
grep -c "please-change-this" config.env
```

L'ultimo comando stampa `0`: non è rimasto alcun segnaposto. Il ciclo usa GNU `sed`, presente su ogni server Linux.

## Configurare HTTPS

OneUptime serve HTTP semplice finché non scegli uno dei due modi per aggiungere HTTPS:

| | Lasciare che OneUptime ottenga un certificato | Usare il tuo reverse proxy |
| --- | --- | --- |
| **TLS termina su** | L'`ingress` di OneUptime, con un certificato Let's Encrypt gratuito che rinnova da solo | Il tuo proxy: Caddy, Nginx o un load balancer |
| **Ti serve** | Un nome di dominio pubblico che punti al server, e le porte 80 e 443 raggiungibili da Internet | Un proxy e un certificato per il tuo dominio |
| **Impostazioni** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |
| **Pagine di stato su domini personalizzati** | Funzionano senza altra configurazione | Il tuo proxy deve servire anche quei domini |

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

`HOST` deve essere un nome di dominio: OneUptime non può ottenere un certificato per un indirizzo IP o per `localhost`. `npm start` genera automaticamente `LETS_ENCRYPT_ACCOUNT_KEY` se lasciato vuoto, e `LETS_ENCRYPT_NOTIFICATION_EMAIL` riceve gli avvisi di rinnovo di Let's Encrypt.

#### Riavvia con le nuove impostazioni

```bash
npm start
```

#### Apri la tua istanza in HTTPS

Apri `https://oneuptime.example.com`. OneUptime ordina il certificato all'avvio e poi lo controlla ogni ora, rinnovandolo quando mancano meno di 30 giorni. Finché non arriva il primo certificato, di solito entro pochi minuti, l'ingress serve un certificato autofirmato temporaneo e il browser ti avvisa.
:::

### Order certificates from another ACME server, or over DNS

OneUptime orders `HOST`'s certificate and the custom domains' from Let's Encrypt, which checks each name by connecting to it on port 80 from the internet. Settings in `config.env` change that:

- **Another ACME server.** `ACME_DIRECTORY_URL` orders them from a certificate authority of your own that speaks ACME, such as step-ca, HashiCorp Vault or Active Directory Certificate Services, which a server without internet access can reach; or from a public one that asks for an external account binding, such as ZeroSSL or Sectigo.
- **`HOST`'s name over DNS (DNS-01).** `ACME_DNS_PROVIDER` proves `HOST`'s name with the TXT record `_acme-challenge.<HOST>`, which OneUptime adds through your DNS provider's API before the check and removes after it, so port 80 can stay closed to the internet. It works with Cloudflare and Amazon Route 53. Custom domains are their owners' names, in zones OneUptime cannot write to: they are still checked on port 80.

Set them besides the settings of [Let OneUptime get a certificate](#let-oneuptime-get-a-certificate), and restart with `npm start`. A `config.env` from before these settings does not have their lines: `npm run update` adds them.

#### Your own ACME server

With step-ca, for example, on a network the internet does not reach:

```ini title="config.env"
HOST=oneuptime.example.internal
PROVISION_SSL=true
HTTP_PROTOCOL=https
ACME_DIRECTORY_URL=https://ca.example.internal/acme/acme/directory
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

OneUptime connects to the ACME server over HTTPS, so it has to trust the server's certificate: put your certificate authority's root in the file `TRUSTED_CA_CERTIFICATES_FILE` names (see [Trust your own certificate authority](#trust-your-own-certificate-authority)). Without it, the order fails and says so. The ACME server then checks `HOST`'s name on port 80 of the server, or over DNS with `ACME_DNS_PROVIDER`. Browsers trust the certificate when the devices they run on trust your certificate authority, and `npm run doctor` checks it against that file too.

For an ACME server that asks for an external account binding, set the key ID and the HMAC key it shows you, here ZeroSSL's:

```ini title="config.env"
ACME_DIRECTORY_URL=https://acme.zerossl.com/v2/DV90
ACME_EAB_KID=your-eab-key-id
ACME_EAB_HMAC_KEY=your-eab-hmac-key
```

OneUptime spaces its orders to stay within Let's Encrypt's rate limits only when it orders from Let's Encrypt. A certificate that lives less than 90 days, as step-ca's do (24 hours unless you change it), is renewed, and warned about by **OneUptime Health** and `npm run doctor`, in the same share of its life as a 90-day one: `HOST`'s is renewed in its last third, 8 hours before a 24-hour certificate expires.

#### Prove HOST's name over DNS

With Cloudflare, create an API token in **My Profile > API Tokens** with the **Zone > Zone > Read** and **Zone > DNS > Edit** permissions for the zone that holds `HOST`:

```ini title="config.env"
ACME_DNS_PROVIDER=cloudflare
ACME_DNS_CLOUDFLARE_API_TOKEN=your-api-token
```

With Amazon Route 53, give the access key of an IAM user:

```ini title="config.env"
ACME_DNS_PROVIDER=route53
ACME_DNS_ROUTE53_ACCESS_KEY_ID=your-access-key-id
ACME_DNS_ROUTE53_SECRET_ACCESS_KEY=your-secret-access-key
# Optional: found by HOST's name when empty.
ACME_DNS_ROUTE53_HOSTED_ZONE_ID=Z0123456789ABCDEFGHIJ
```

On an EC2 instance, leave the access key empty to use the role of the instance's profile instead, and set the instance's metadata hop limit to 2, so that containers reach it. The IAM user or role needs these permissions:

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

OneUptime waits until Route 53 serves the record on all of its name servers before the ACME server checks it. When an order fails, **OneUptime Health** in the Admin Dashboard says why, as the DNS provider answered: a token or key it does not take, a missing permission, or no zone that holds `HOST`. A record OneUptime cannot remove after an order does no harm: the log names it, and you can remove it by hand.

### Use your own certificate

OneUptime's ingress serves `HOST` over HTTPS with a certificate you already have: one your own certificate authority issued, a wildcard certificate, or one you bought. No proxy goes in front, and nothing is ordered from Let's Encrypt.

:::steps
#### Put the certificate in the certs folder

Copy the certificate, followed by its chain, and its private key into the `certs` folder of the OneUptime folder, and keep the key to its owner:

```bash
cp /path/to/fullchain.pem certs/oneuptime.crt
cp /path/to/privkey.pem certs/oneuptime.key
chmod 600 certs/oneuptime.key
```

Both files are in PEM form. The certificate file starts with `-----BEGIN CERTIFICATE-----`: your domain's certificate first, then the certificates of the authorities that issued it, as `fullchain.pem` holds them. The key file starts with `-----BEGIN PRIVATE KEY-----`, or a line like it, and has no passphrase, which the ingress cannot type: `openssl pkey -in key.pem -out key-without-passphrase.pem` writes it without one. A `.pfx` or `.p12` file gives both with `openssl pkcs12 -in cert.pfx -nokeys -out oneuptime.crt` and `openssl pkcs12 -in cert.pfx -nocerts -nodes -out oneuptime.key`. Git leaves your files in the `certs` folder alone.

#### Name the files in config.env

```ini title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
PROVISION_SSL=false
SSL_CERTIFICATE_FILE=./certs/oneuptime.crt
SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key
```

The certificate has to cover `HOST`: its name, or a wildcard such as `*.example.com`. Both paths start with `./certs/`: Docker Compose mounts that folder, read-only, in the ingress, and no other folder of this server. A `config.env` from before these settings does not have the lines: `npm run update` adds them.

#### Restart with the new settings

```bash
npm start
```

`npm start` checks the files first, as the ingress does. It stops when a file is missing, when the key is not the certificate's, when the certificate does not cover `HOST`, has expired or comes after its chain, and when `PROVISION_SSL=true` would order another certificate for `HOST` besides. It says what to change, and which certificate `HOST` is served with when nothing is wrong. `npm run doctor` says the same.

#### Open your instance over HTTPS

Open `https://oneuptime.example.com`. Your browser shows your certificate.
:::

To renew the certificate, copy the new files over the old ones, under the same names. The ingress reads them again every minute and serves the new certificate within a minute or two, with no restart. It serves only a pair that passes its checks: a renewed certificate with the old key, for example, is not served. The ingress then keeps the certificate it has and says why in its log, `docker compose logs ingress`.

**OneUptime Health** in the Admin Dashboard warns 14 days before the certificate `HOST` is served with expires, and emails the server admins. It also says when the ingress serves its temporary certificate instead, which happens when it has never been able to serve yours, and where to look.

The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) mounts no `certs` folder: to use your own certificate, run OneUptime with the installer.

### Usare il tuo reverse proxy

Questi passi eseguono il proxy sullo stesso server di OneUptime. Se il tuo proxy gira su un'altra macchina, salta il primo passo, punta il proxy alla porta 80 di questo server e, con il firewall del tuo provider cloud, lascia che solo il proxy raggiunga le porte 80 e 443: un visitatore che raggiunge OneUptime aggirando il proxy può scegliere l'indirizzo con cui OneUptime lo conta.

:::steps
#### Sposta l'ingress dalle porte 80 e 443

Il proxy ha bisogno delle porte 80 e 443, quindi sposta l'ingress su altre porte, pubblicate solo sull'indirizzo di loopback `127.0.0.1` di questo server, così i visitatori raggiungono OneUptime soltanto attraverso il tuo proxy:

```ini title="config.env"
ONEUPTIME_HTTP_PORT=127.0.0.1:8080
STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443
```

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

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Caddy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
map $http_upgrade $oneuptime_connection_upgrade {
    default upgrade;
    ""      close;
}

server {
    listen 80;
    server_name oneuptime.example.com;
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl;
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

    # MCP clients keep a stream open.
    location /mcp {
        proxy_pass http://127.0.0.1:8080;
        proxy_buffering off;
        proxy_read_timeout 120s;
        proxy_send_timeout 120s;
    }
}
```
I percorsi dei certificati sono quelli in cui Certbot mette un certificato Let's Encrypt; usa i percorsi del tuo certificato se viene da altrove. Controlla il file e ricarica Nginx con `sudo nginx -t && sudo systemctl reload nginx`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Nginx and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Traefik
Run Traefik on this server as a service, or in a container with `network_mode: host`, so it reaches `127.0.0.1:8080`. Its static configuration names the entry points, a certificate resolver and a longer read timeout, and a file of dynamic configuration sends `HOST` to OneUptime:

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
Traefik gets and renews the certificate itself, passes on the host name, sets `X-Forwarded-Proto` and `X-Forwarded-For` in place of any a visitor sends, and passes WebSocket connections and MCP streams through. From Traefik 3 on, it ends a request it has not read within 60 seconds, such as a long upload: `readTimeout` gives it the 300 seconds of OneUptime's own ingress. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Restart Traefik after you change its static configuration; it reads the dynamic file again by itself.

With Cloudflare's proxy in front of Traefik too, list Cloudflare's addresses under the entry point's `forwardedHeaders.trustedIPs`, so that Traefik keeps the visitor's address Cloudflare sends, and set `TRUSTED_PROXY_HOPS=3`: Cloudflare, Traefik and the ingress.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Traefik and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab HAProxy
HAProxy reads the certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`. Keep the `global` section of `/etc/haproxy/haproxy.cfg`, and put these sections after it, in place of the rest:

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
    bind :80
    http-request redirect scheme https code 301

frontend oneuptime_https
    bind :443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem
    http-request set-header X-Forwarded-Proto https
    default_backend oneuptime

backend oneuptime
    server ingress 127.0.0.1:8080
```
HAProxy passes on the host name as the browser sent it, `option forwardfor` adds the visitor's address to `X-Forwarded-For`, and `timeout tunnel` keeps WebSocket connections open while they are quiet. It limits no request body, and OneUptime's ingress refuses one over 50 MB. Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts HAProxy and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Apache
On Debian and Ubuntu, turn on the modules the site needs:

```bash
sudo a2enmod ssl proxy proxy_http proxy_wstunnel headers rewrite
```

```apache title="/etc/apache2/sites-available/oneuptime.conf"
<VirtualHost *:80>
    ServerName oneuptime.example.com
    Redirect permanent / https://oneuptime.example.com/
</VirtualHost>

<VirtualHost *:443>
    ServerName oneuptime.example.com

    SSLEngine on
    SSLCertificateFile    /etc/letsencrypt/live/oneuptime.example.com/fullchain.pem
    SSLCertificateKeyFile /etc/letsencrypt/live/oneuptime.example.com/privkey.pem

    # The host name the browser sent, the scheme, and the limits OneUptime's own ingress uses.
    ProxyPreserveHost On
    RequestHeader set X-Forwarded-Proto "https"
    ProxyTimeout 300
    LimitRequestBody 52428800

    # WebSocket connections.
    RewriteEngine On
    RewriteCond %{HTTP:Upgrade} =websocket [NC]
    RewriteRule ^/(.*)$ ws://127.0.0.1:8080/$1 [P,L]

    # MCP clients keep a stream open.
    ProxyPass        /mcp http://127.0.0.1:8080/mcp flushpackets=on
    ProxyPassReverse /mcp http://127.0.0.1:8080/mcp

    ProxyPass        / http://127.0.0.1:8080/
    ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
Apache adds the visitor's address to `X-Forwarded-For` itself. The certificate paths are where Certbot puts a Let's Encrypt certificate; use your own certificate's paths if it comes from elsewhere. Turn the site on and reload Apache with `sudo a2ensite oneuptime && sudo apachectl configtest && sudo systemctl reload apache2`.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Apache and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab Cloudflare Tunnel
Cloudflare ends TLS at its edge, and `cloudflared` on this server brings each request to the ingress, so no port of this server has to be open to the internet. Create the tunnel with `cloudflared tunnel create oneuptime`, which writes its credentials file, and point `HOST` at it with `cloudflared tunnel route dns oneuptime oneuptime.example.com`. Then move the credentials file to `/etc/cloudflared`, and send `HOST` to the ingress:

```yaml title="/etc/cloudflared/config.yml"
tunnel: <tunnel ID>
credentials-file: /etc/cloudflared/<tunnel ID>.json

ingress:
  - hostname: oneuptime.example.com
    service: http://localhost:8080
  - service: http_status:404
```
Run `cloudflared` on this server as a service, or in a container with `network_mode: host`, so it reaches `localhost:8080`, and restart it after you change the file. In a tunnel you manage from Cloudflare's dashboard instead, route `HOST` to the service `http://localhost:8080` there.

Cloudflare passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It ends a request with error 524 when OneUptime takes more than 100 seconds to answer it, where OneUptime's own ingress waits 300 seconds. It takes request bodies of up to 100 MB on its Free and Pro plans, more than the 50 MB OneUptime's ingress takes.

Cloudflare passes on only the names it serves: status pages, dashboards and forms on their own domains reach the tunnel only as zones of your Cloudflare account, each routed to the tunnel with a rule of its own above the last one, or as custom hostnames of Cloudflare for SaaS.

`config.env` keeps the settings of the steps above: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts Cloudflare and the ingress, as `cloudflared` adds no address to `X-Forwarded-For`. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
@tab AWS ALB
An Application Load Balancer ends TLS with a certificate from AWS Certificate Manager, and forwards each request to port 80 of this server. As with any proxy on another machine, skip the first step above: the ingress stays on ports 80 and 443, and only the load balancer's security group may reach them. Set up the load balancer with:

- A target group with the protocol `HTTP` and the port `80`, this server as its target, and health checks on the path `/status/live`, which OneUptime answers whatever the host name.
- A listener for `HTTPS` on port 443, with your certificate, that forwards to the target group, and one for `HTTP` on port 80 that redirects to HTTPS.
- An idle timeout of 300 seconds in the load balancer's attributes, in place of 60, as long as OneUptime's own ingress waits for its slowest answers.

The load balancer passes on the host name, sends `X-Forwarded-Proto`, adds the visitor's address to `X-Forwarded-For`, and passes WebSocket connections through. It limits no request body, and OneUptime's ingress refuses one over 50 MB.

`config.env` keeps the settings of the step that tells OneUptime it is behind a proxy: `HTTP_PROTOCOL=https`, `PROVISION_SSL=false` and `TRUSTED_PROXY_HOPS=2`, which counts the load balancer and the ingress. `npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`
:::

Each of them sends `X-Forwarded-Proto`, which tells OneUptime that a visitor came over HTTPS. Any other proxy has to send it too, or the sign-in cookies of status pages and dashboards on your custom domains are not kept on HTTPS.

#### Apri la tua istanza tramite il proxy

Apri `https://oneuptime.example.com`. Dovresti vedere la pagina di accesso di OneUptime, servita con il certificato del tuo proxy.
:::

> [!NOTE]
> Dietro il tuo proxy, invia la telemetria tramite OTLP/HTTP (`/otlp`). OTLP su gRPC raggiunge OneUptime solo quando è il suo ingress a terminare TLS (`PROVISION_SSL=true`).

### Custom domains behind your own proxy

Status pages, dashboards and forms on their own domains reach OneUptime through your proxy as well, so the proxy has to serve each of those domains over HTTPS. Two setups do that with no change to the proxy when someone adds a domain, and only for a domain whose CNAME record OneUptime has verified:

| | Caddy orders the certificates | HAProxy passes the domains on to OneUptime |
| --- | --- | --- |
| **Who orders a domain's certificate** | Caddy, the first time someone opens the domain | OneUptime, from Let's Encrypt, once the domain is verified |
| **HOST's certificate** | Caddy's | Your proxy's |
| **Settings** | Those of the steps above | `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt`, `INGRESS_PROXY_PROTOCOL=true`, `TRUSTED_PROXY_HOPS=1` |

Nginx does neither: it orders no certificates, and while it ends TLS for `HOST` it cannot also pass other names on whole and still name each visitor to OneUptime. Behind Nginx, upload a certificate for each domain under its **Altri campi**, or put Caddy or HAProxy in front of OneUptime instead.

#### Let Caddy order the certificates

Before Caddy orders a certificate for a name it has none for, it asks OneUptime. `GET /status-page-api/custom-domain-allowed?domain=<name>` answers `200` for the domain of a status page, a dashboard or a form whose CNAME record OneUptime has verified, and `404` for any other name, so nobody can make Caddy order certificates for names of their own. Replace the Caddyfile of the steps above with:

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

Reload Caddy, for example with `sudo systemctl reload caddy`. `config.env` keeps the settings of the steps above, `TRUSTED_PROXY_HOPS=2` included: Caddy replaces any `X-Forwarded-For` a visitor sends with the address it sees.

The first visit to a newly verified domain waits a few seconds while Caddy orders its certificate. A domain verified in the last minute may answer `404` until the minute is over, as OneUptime keeps each answer a minute. Caddy passes each name on as the browser sent it, so OneUptime serves that domain's status page, dashboard or form.

#### Pass the domains on to OneUptime with HAProxy

Here HAProxy ends TLS for `HOST` with its own certificate, and passes every other name on whole to OneUptime's ingress, which orders each domain's certificate from Let's Encrypt and serves it, as it does with no proxy in front. A connection passed on whole has no `X-Forwarded-For` for the proxy to add the visitor to, so HAProxy names each visitor with the PROXY protocol instead, on every connection it opens to the ingress, `HOST`'s included. The ingress then adds the only `X-Forwarded-For` entry OneUptime counts, so `TRUSTED_PROXY_HOPS` goes back to `1`.

The ingress sees HAProxy's connections come from the gateway of OneUptime's Docker network. Print its address:

```bash
docker network ls --quiet --filter name=_oneuptime | xargs docker network inspect --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'
```

Put it in `config.env`, in place of `172.18.0.1`, next to the settings of the steps above:

```ini title="config.env"
TRUSTED_PROXY_HOPS=1
CUSTOM_DOMAIN_CERTIFICATES=letsencrypt
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=172.18.0.1
```

HAProxy reads `HOST`'s certificate, followed by its chain, and its key from one file: `cat fullchain.pem privkey.pem > /etc/haproxy/certs/oneuptime.example.com.pem`.

```text title="/etc/haproxy/haproxy.cfg"
defaults
    timeout connect 5s
    timeout client  300s
    timeout server  300s
    timeout tunnel  1h

# Port 80: HOST goes to HTTPS. Every other name goes on to OneUptime,
# which answers Let's Encrypt's checks of the custom domains there.
frontend oneuptime_http
    bind :80
    mode http
    http-request redirect scheme https code 301 if { hdr(host) -i oneuptime.example.com }
    default_backend oneuptime_ingress_http

# Port 443: TLS for HOST ends at HAProxy. Every other name passes on whole.
frontend oneuptime_https
    bind :443
    mode tcp
    tcp-request inspect-delay 5s
    tcp-request content accept if { req.ssl_hello_type 1 }
    use_backend oneuptime_host_tls if { req.ssl_sni -i oneuptime.example.com }
    default_backend oneuptime_ingress_tls

backend oneuptime_host_tls
    mode tcp
    server host 127.0.0.1:4443 send-proxy-v2

frontend oneuptime_host
    bind 127.0.0.1:4443 ssl crt /etc/haproxy/certs/oneuptime.example.com.pem accept-proxy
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

Check the file and reload HAProxy with `haproxy -c -f /etc/haproxy/haproxy.cfg && sudo systemctl reload haproxy`, then run `npm start`. The ingress now takes only connections that open with the PROXY protocol on ports 8080 and 8443, and `npm start`, `npm run doctor` and the bundled probe reach it on `127.0.0.1:7848` instead (see [Behind a load balancer that sends the PROXY protocol](#behind-a-load-balancer-that-sends-the-proxy-protocol)).

`npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.` A custom domain is served with its own Let's Encrypt certificate within 15 minutes of being verified: its Status column says when.

## Send OTLP over gRPC

The ingress takes OTLP over gRPC without TLS on port 4317 of the server, the OpenTelemetry default, where `ONEUPTIME_OTLP_GRPC_PORT` in `config.env` publishes it. Point an exporter at `oneuptime.example.com:4317` with TLS off, and send your ingestion key in the `x-oneuptime-token` header. In an OpenTelemetry Collector:

```yaml title="otel-collector-config.yaml"
exporters:
  otlp:
    endpoint: oneuptime.example.com:4317
    tls:
      insecure: true
    headers:
      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

Without TLS, anyone on the network between the exporter and OneUptime can read the ingestion key and the telemetry, so use port 4317 on a network you trust. Over the internet, send gRPC over TLS: to port 443 when OneUptime gets its own certificate (`PROVISION_SSL=true`), or through your own proxy.

### Through your own proxy

Your proxy ends TLS and passes gRPC on to port 4317 as HTTP/2 without TLS. With the proxy on this server, publish the port on the loopback address only, as [Use your own reverse proxy](#use-your-own-reverse-proxy) does:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317
```

Then have the proxy send the OTLP gRPC services there, next to what it sends to OneUptime already:

:::tabs
@tab Caddy
```text title="Caddyfile"
oneuptime.example.com {
	@otlpGrpc path /opentelemetry.proto.collector.*
	reverse_proxy @otlpGrpc h2c://localhost:4317
	reverse_proxy localhost:8080
}
```
@tab Nginx
```nginx title="/etc/nginx/conf.d/oneuptime.conf"
server {
    listen 443 ssl;
    http2 on;
    server_name oneuptime.example.com;

    location /opentelemetry.proto.collector. {
        grpc_pass grpc://127.0.0.1:4317;
        # The limit OneUptime's own ingress uses for gRPC.
        client_max_body_size 4M;
    }

    location / {
        proxy_pass http://127.0.0.1:8080;
    }
}
```
Add the `location` and `http2 on;` to the server you already have, and keep its certificate and `proxy_set_header` lines. Nginx before 1.25.1 takes `listen 443 ssl http2;` instead of `http2 on;`.
@tab Traefik
```yaml title="traefik-dynamic.yaml"
http:
  routers:
    oneuptime-otlp-grpc:
      rule: Host(`oneuptime.example.com`) && PathPrefix(`/opentelemetry.proto.collector.`)
      service: oneuptime-otlp-grpc
      tls: {}
  services:
    oneuptime-otlp-grpc:
      loadBalancer:
        servers:
          - url: h2c://127.0.0.1:4317
```
:::

Exporters then send to `oneuptime.example.com:443` over TLS, without `insecure: true`. With the proxy on another machine, point it at port 4317 of this server rather than `127.0.0.1:4317`, and let only the proxy reach that port.

### Close the port

Leave the setting empty in `config.env`, and run `npm start`:

```ini title="config.env"
ONEUPTIME_OTLP_GRPC_PORT=
```

OTLP over HTTP keeps working on `ONEUPTIME_HTTP_PORT`. A `config.env` from before this setting has no line for it, so the port stays closed until `npm run update` adds the line. `NGINX_HTTP2=off` turns gRPC off on this port too.

`npm run doctor` sends the port a call with no key, as an exporter would, and says whether OneUptime answers it.

## Indirizzi dei visitatori

OneUptime conta ogni visitatore in base all'indirizzo da cui si collega: i limiti di accesso, gli altri limiti per indirizzo e le allowlist IP delle pagine di stato e delle dashboard lo leggono tutti. Due configurazioni richiedono un'impostazione perché quell'indirizzo sia proprio quello del visitatore:

| Configurazione | Impostazione |
| --- | --- |
| Le persone raggiungono OneUptime via IPv6, ad esempio tramite un record `AAAA` | IPv6 sulla rete di OneUptime, in `docker-compose.override.yml` |
| Il tuo reverse proxy sta davanti a OneUptime | `TRUSTED_PROXY_HOPS=2`, con l'ingress pubblicato su `127.0.0.1` (vedi [Usare il tuo reverse proxy](#usare-il-tuo-reverse-proxy)) |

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

Quando più persone accedono da uno stesso indirizzo di rete privata, la pagina **Integrità di OneUptime** dell'Admin Dashboard lo segnala, con l'impostazione che lo cambia.

### Behind a load balancer that sends the PROXY protocol

A load balancer that ends each connection itself passes every visitor on to OneUptime from its own address, so OneUptime counts all of them as one visitor. Most such load balancers can send the PROXY protocol, which names the visitor at the start of each connection: in DigitalOcean's and Hetzner's load balancer settings it is a switch called **Proxy Protocol**, and on a Linode NodeBalancer the **Proxy Protocol** of each port's configuration.

Turn it on at the load balancer and in `config.env` at the same time. With it on, the ingress takes only connections that open with the PROXY protocol where `ONEUPTIME_HTTP_PORT`, `STATUS_PAGE_HTTPS_PORT` and `ONEUPTIME_OTLP_GRPC_PORT` publish it, and drops any other:

```ini title="config.env"
INGRESS_PROXY_PROTOCOL=true
INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES=10.0.0.0/8
```

`INGRESS_PROXY_PROTOCOL_TRUSTED_ADDRESSES` are the addresses the load balancer connects to this server from, separated by commas: the range of its private network, or its own addresses. OneUptime takes the visitor's address from the PROXY protocol only on connections from them, and a connection from anywhere else keeps its own. Then run `npm start`, which stops if the switch is on without an address.

Let nothing but the load balancer reach those ports, with your cloud provider's firewall: whoever reaches them from an address you trust can name any address as theirs.

This server's own requests, from the bundled probes, the check that ends `npm start` and `npm run doctor`, go to `127.0.0.1:7848`, where the ingress takes them without the PROXY protocol while it is on; `npm start` points the probes there, and says so. Keep `TRUSTED_PROXY_HOPS` as it is: a load balancer that sends the PROXY protocol adds no `X-Forwarded-For`.

The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) takes both settings in its `.env`. Its probe reaches the ingress by its name on the quickstart's own network, so point it at the port that takes requests without the PROXY protocol there too, with `GLOBAL_PROBE_1_ONEUPTIME_URL=http://ingress:7848` in the same `.env`: otherwise it shows Disconnected and runs no monitor.

To turn it off, empty `INGRESS_PROXY_PROTOCOL` in `config.env`, turn it off at the load balancer, and run `npm start`.

When several people sign in from one private network address, the **OneUptime Health** page of the Admin Dashboard says so, with the setting that changes it.

## Behind an outbound proxy

When this server reaches the internet only through a proxy, three parts of OneUptime need it. Each takes it from a place of its own:

| What reaches the internet | Where its proxy is set |
| --- | --- |
| OneUptime's app and global Runner, and the worker, critical worker and telemetry writer of the scale overlay: email and SMS providers, Slack, Microsoft Teams, webhooks, AI providers and Let's Encrypt | `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY` in `config.env` |
| The probe, for the sites it monitors | `GLOBAL_PROBE_1_HTTPS_PROXY_URL`, `GLOBAL_PROBE_1_HTTP_PROXY_URL` and `GLOBAL_PROBE_1_NO_PROXY` in `config.env` |
| Docker, as it pulls OneUptime's images | The Docker daemon's own proxy |

Before it pulls anything, `npm start` warns when a proxy is set but the Docker daemon has none, and when your shell has a proxy that `config.env` does not name.

:::steps
### Set the proxy in config.env

```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```

A user name and password go in the URL, percent-encoded: `http://user:p%40ss@proxy.corp.example:3128` for the password `p@ss`. Name the proxy by an address the containers reach. Inside a container, `127.0.0.1` and `localhost` are the container itself, not this server.

OneUptime's own services are always reached directly. `NO_PROXY` names the other hosts to reach directly, separated by commas: a name, a suffix such as `.corp.example`, or a range such as `10.0.0.0/8`. A `config.env` from before these lines does not have them: `npm run update` adds them.

### Give the Docker daemon the proxy

On Linux, open a drop-in for Docker's service:

```bash
sudo systemctl edit docker
```

Add these lines and save:

```ini
[Service]
Environment="HTTPS_PROXY=http://proxy.corp.example:3128"
Environment="HTTP_PROXY=http://proxy.corp.example:3128"
Environment="NO_PROXY=localhost,127.0.0.1"
```

Restart Docker. OneUptime's containers stop while it restarts:

```bash
sudo systemctl restart docker
```

`docker info` now shows the proxy as `HTTP Proxy` and `HTTPS Proxy`. On Docker Desktop, set it in Docker Desktop's own settings instead, under Resources, then Proxies.

### Start OneUptime

```bash
npm start
```

The containers are created again with the proxy. `docker compose restart` does not read `config.env` again.
:::

To see what the server uses, open the Support Bundle in the Admin Dashboard. Its `outboundProxy` names the proxy by host and port, never its user name or password, and lists the hosts reached directly whatever `NO_PROXY` says. See [Private Network Access](/docs/self-hosted/private-network-access#behind-an-outbound-proxy) for which connections use the proxy.

## Trust your own certificate authority

OneUptime trusts the public certificate authorities. A server whose certificate your own certificate authority signed is refused until OneUptime trusts that authority too: an SMTP relay, an SSO provider, a webhook, a site you monitor, or a proxy that inspects TLS. One setting makes every part of OneUptime trust it.

:::steps
### Put the certificates on the server

Copy the certificate of your certificate authority into the `certs` folder of the OneUptime folder, and let every user of the server read it:

```bash
cp /path/to/corp-root-ca.pem certs/ca-certificates.pem
chmod 644 certs/ca-certificates.pem
```

The file is in PEM form: it starts with `-----BEGIN CERTIFICATE-----`. To trust several authorities, put their certificates one after another in the file. A certificate in DER form converts with `openssl x509 -inform der -in ca.crt -out ca.pem`. Git leaves your files in the `certs` folder alone.

### Name the file in config.env

```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```

A path that does not start with `/` is read from the OneUptime folder. A `config.env` from before this setting does not have the line: `npm run update` adds it.

### Start OneUptime

```bash
npm start
```

`npm start` checks the file first. It stops when the file is missing or holds no certificate, and says how many certificate authorities OneUptime trusts.
:::

Docker Compose mounts the file, read-only, in the app, the ingress, the probes and the global Runner, and in the worker, the critical worker and the telemetry writer of the scale overlay. Each of them trusts it besides the public certificate authorities: for email, single sign-on, webhooks, AI providers, Let's Encrypt and every monitor. As they start, the probes also give it to the browsers of synthetic monitors. The [standalone quickstart](#standalone-quickstart-no-clone-no-nodejs) mounts no such file: to trust a certificate authority of your own, run OneUptime with the installer.

Each container reads the file as it starts. After you change what the file holds, restart OneUptime:

```bash
npm stop
npm start
```

`NODE_EXTRA_CA_CERTS` and `NODE_TLS_REJECT_UNAUTHORIZED` in `config.env` reach no container, so they change nothing: `npm run doctor` says so when it finds them. Do not turn certificate checks off to reach such a server. Anyone on the network could then read and change what OneUptime sends.

`TWILIO_CA_BUNDLE`, when set, names the only certificate authorities that OneUptime's requests to Twilio trust: not the public ones, and not yours. Leave it empty, and those requests trust both.

**OneUptime Health** in the Admin Dashboard warns 30 days before one of your certificate authorities expires, and says when one has expired or the file cannot be read. The Support Bundle lists them in `trustedCaCertificates`: the name, issuer, expiry date and fingerprint of each one, never the file itself.

## Checklist per la produzione

Docker Compose esegue una sola copia di ogni servizio su un unico server, il che si adatta a team piccoli e homelab. Prima di affidartici, ripassa questa lista.

| Ambito | Cosa fare |
| --- | --- |
| **Secret** | Nessun valore in `config.env` è ancora un segnaposto `please-change-this-to-random-value`. Vedi [Genera secret casuali](#genera-secret-casuali), e [Cambia la password del database](#cambia-la-password-del-database) per un'installazione avviata con il segnaposto in `DATABASE_PASSWORD`. |
| **HTTPS** | OneUptime si raggiunge in HTTPS e `HTTP_PROTOCOL=https` è impostato. Vedi [Configurare HTTPS](#configurare-https). |
| **Registrazioni** | Quando il tuo team ha i suoi account, disattiva **Consenti la registrazione** in **Impostazioni > Autenticazione** nell'Admin Dashboard. |
| **Link di accesso** | La pagina di accesso propone di inviare via e-mail un link che fa accedere la persona, e per questo serve un server di posta. Se non lo vuoi, disattiva **Consenti l'accesso con un link inviato via e-mail** in **Impostazioni > Autenticazione** nell'Admin Dashboard. Vedi [Accedere con un link inviato via e-mail](/docs/introduction/your-account#accedere-con-un-link-inviato-via-e-mail). |
| **Firewall** | Solo le porte 80 e 443 (e SSH) sono aperte verso Internet. OneUptime pubblica la porta 5400 di PostgreSQL solo su `127.0.0.1`. Chiudi ogni altra porta che pubblichi con il firewall del tuo provider cloud: le regole di `ufw` non si applicano alle porte che Docker pubblica. |
| **Start at boot** | Docker starts at every boot, so OneUptime comes back after a reboot. On a server with systemd, `systemctl is-enabled docker` prints `enabled`; if it does not, run `sudo systemctl enable docker`. The installer turns this on, and `npm start` and `npm run doctor` say when it is off. |
| **Indirizzi dei visitatori** | La pagina **Integrità di OneUptime** dell'Admin Dashboard non segnala che più persone accedono da uno stesso indirizzo. Vedi [Indirizzi dei visitatori](#indirizzi-dei-visitatori). |
| **Backup** | PostgreSQL viene salvato ogni giorno e le copie lasciano il server. Vedi [Backup e ripristino](#backup-e-ripristino). A restore has been rehearsed: see [Disaster Recovery](/docs/installation/disaster-recovery#rehearse-a-restore). |
| **E-mail** | Un server di posta è configurato in **Impostazioni > Notifiche > E-mail** nell'Admin Dashboard, così OneUptime può inviare inviti e notifiche. Vedi [SMTP](/docs/emails/smtp). |
| **Disco** | Lo spazio libero è tenuto d'occhio. ClickHouse cresce con la telemetria che conservi (vedi [Dimensionamento e pianificazione della capacità](/docs/installation/sizing)); il log di ogni container è limitato a 50 MB (3 file ruotati). Docker's data root is on a disk with room to grow: see [Put OneUptime's data on its own disk](#put-oneuptimes-data-on-its-own-disk). |
| **Aggiornamenti** | OneUptime viene aggiornato almeno una volta alla settimana. Le release escono spesso. Vedi [Aggiornare OneUptime](#aggiornare-oneuptime). |
| **Alta disponibilità** | Se ti serve, passa al [chart Helm](https://artifacthub.io/packages/helm/oneuptime/oneuptime) su Kubernetes. See [Move OneUptime](/docs/installation/move). |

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

PostgreSQL holds everything you configure: monitors, incidents, status pages, users. `npm run backup` dumps it to a file in the `Backups` folder, and `npm start` schedules it every night. The Enterprise Edition can also back up PostgreSQL and ClickHouse on a schedule, to storage you own, from the Admin Dashboard: see [Backups](/docs/installation/backups). [Disaster Recovery](/docs/installation/disaster-recovery) says how much each way of backing up can lose, and how to rehearse a restore.

:::steps
### Dai allo script di backup la password del database

Lascia vuoto `DATABASE_BACKUP_PASSWORD` in `config.env` per riutilizzare automaticamente `DATABASE_PASSWORD` (oppure imposta una password dedicata se PostgreSQL è esterno).

### Esegui il backup

```bash
npm run backup
```

It runs Docker directly without `sudo` and writes `Backups/db-<date>T<time>Z-v<version>.backup`, named for when it started, in UTC, and the OneUptime version that made it. After a good backup it deletes the ones made more than `BACKUP_KEEP_DAYS` days before it (14 by default; 0 keeps them all), and it refuses to start when the folder has less room than the last backup's size and a fifth more, rather than fill the disk the database lives on. Back up `config.env` (especially `ENCRYPTION_SECRET`) separately.

Ogni esecuzione dice a OneUptime com'è andata: Configurazione del server, nell'Admin Dashboard, mostra quando è terminato l'ultimo backup, e lo segnala quando un backup è fallito o l'ultimo ha più di una settimana. Un'esecuzione il cui dump è fallito lo dice e termina con un errore, così un job cron se ne accorge.

### Check the nightly backup

`npm start` schedules `npm run backup` every day at 03:00, this server's time: with a systemd timer, `oneuptime-backup.timer`, when it runs as root, else in `/etc/cron.d/oneuptime-backup`, else in your crontab. Each scheduled run writes what it did to `Backups/backup.log`, and leaves 2 GB free on the disk besides its dump (a tenth of a disk smaller than 20 GB): when there is less room, it makes no dump, and Server Setup says the backup failed for lack of disk space. Where it is a systemd timer, this says when it runs next:

```bash
systemctl list-timers oneuptime-backup.timer
```

In a crontab, `crontab -l` shows it. To back up at another time, set `BACKUP_AT` in `config.env` (such as `BACKUP_AT=01:30`) and run `npm start`. To turn the schedule off, set `BACKUP_SCHEDULE=off` and run `npm start`. `npm run doctor` says when the schedule is missing or out of date, and `npm run doctor -- --fix` puts it back. `npm start` schedules nothing while the Enterprise Edition's scheduled backups are on, or while a cron job of your own runs `npm run backup`. `backup.sh` and `restore.sh` run from their own folder, so `bash /opt/oneuptime/backup.sh` works from any folder.

### Check that a backup restores

A backup that was written is not yet a backup that restores. To check one, run:

```bash
npm run backup -- --verify
```

After the backup, it restores the dump into a scratch PostgreSQL in Docker, with `pg_restore --exit-on-error`, counts its projects, and removes the scratch PostgreSQL. Nothing OneUptime uses changes. When the dump does not restore, the run says why and ends with an error, and the dump is kept. Set `BACKUP_VERIFY=weekly` in `config.env`, and the nightly backup checks its dump once a week, and every night after a check that did not pass.

The check needs free disk space where Docker keeps its data, for a second copy of the database. When there is not enough, or Docker cannot start the scratch PostgreSQL, the check does not run: the run says why and ends with an error, and the backup is kept. Each check tells OneUptime how it went, so Server Setup shows when a backup last restored and how long the restore took. With `BACKUP_VERIFY=weekly` and no check passed in 30 days, Server Setup says the backups are not proven restorable.

### Copia i backup fuori dal server

Un backup sullo stesso disco del database non sopravvive alla perdita di quel disco.

Set `BACKUP_OFFSITE_DESTINATION` in `config.env`, and `npm run backup` copies each backup it makes there, checks that the copy is the backup's size, and deletes the copies there made more than `BACKUP_KEEP_DAYS` days before it, never the one it just made. It copies with rclone, in the `rclone/rclone` Docker image, so there is nothing to install. Left empty, as it ships, the backups stay on this server only. `BACKUP_OFFSITE_DESTINATION` is one of:

- `s3://my-bucket/oneuptime`: a folder in an Amazon S3 bucket. Put the bucket's region in `BACKUP_OFFSITE_REGION` (`us-east-1` when empty), and an access key in `BACKUP_OFFSITE_ACCESS_KEY_ID` and `BACKUP_OFFSITE_SECRET_ACCESS_KEY`, or neither on a server whose instance role may use the bucket.
- The same in storage that speaks S3, such as MinIO, Cloudflare R2, Backblaze B2 or Wasabi, with its address in `BACKUP_OFFSITE_ENDPOINT`, such as `https://<account-id>.r2.cloudflarestorage.com`.
- `sftp://backup@nas.example.com/oneuptime`: a folder on a server you reach over SSH. The path is from the root of that server, so `sftp://backup@nas.example.com/~/oneuptime` is a folder in the home folder of `backup`, and `nas.example.com:2222` connects to port 2222. It signs in with the private key `BACKUP_OFFSITE_SSH_KEY` names, else `~/.ssh/id_ed25519`, `id_ecdsa` or `id_rsa`, and only to a server whose key is in `~/.ssh/known_hosts`: connect to it once with `ssh` to put it there. These are the files of the user that runs the backup; the nightly backup runs as the user that ran `npm start`.
- `/mnt/nas/oneuptime`: a folder on this server, such as a network share mounted there.

```bash title="config.env"
BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime
BACKUP_OFFSITE_REGION=eu-west-1
BACKUP_OFFSITE_ACCESS_KEY_ID=your-access-key-id
BACKUP_OFFSITE_SECRET_ACCESS_KEY=your-secret-access-key
```

The key, or the SSH account, needs to write, read, list and delete files there. `npm run doctor` does each of these with a test file, and says which failed, so a mistake shows before the night's backup. The keys and the passphrase are never shown, or written to `Backups/backup.log`. Only the PostgreSQL backup is copied: the ClickHouse backups described below are not.

When a copy fails, the backup stays in the `Backups` folder, the run says why and ends with an error, and Server Setup shows the backup as failing: it says the last backup was not copied off the server. Otherwise Server Setup says whether the last backup was copied off the server, or is on this server only.

To copy `config.env` too, with the `ENCRYPTION_SECRET` a restore needs, set `BACKUP_OFFSITE_INCLUDE_CONFIG=true` and a long passphrase in `BACKUP_OFFSITE_PASSPHRASE`. Beside each backup, `config.env` is copied encrypted with that passphrase, as `config-<date>T<time>Z-v<version>.env.enc`. To read it, with OpenSSL 1.1.1 or later, which asks for the passphrase:

```bash
openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -in config-<date>T<time>Z-v<version>.env.enc -out config.env
```

Keep the passphrase somewhere other than this server, such as a password manager: without it, the copy of `config.env` cannot be read.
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

`--with-clickhouse` salva una sola volta ogni tabella che contiene righe, non le tabelle e le viste costruite sopra, che OneUptime ricrea da sé. Le righe vengono scritte non compresse, e un'esecuzione viene rifiutata quando la cartella non ha spazio per contenerle. Nessuno dei due modi salva i vault di indirizzi e utenti di Security Events, che ricordano chi era un indirizzo o un utente solo per 30 giorni.

Nella destinazione di un backup nativo, `{BACKUP}` diventa il nome del dump, così ogni backup ha un posto tutto suo: ClickHouse non sovrascrive alcun backup, quindi una destinazione con `{DAY}` fallisce un mese dopo, quando il backup di quel giorno è già lì. Un backup `File(...)` ha bisogno di spazio sul disco di ClickHouse, e un'esecuzione viene rifiutata quando ce n'è troppo poco; viene eliminato insieme al suo dump. Uno in S3 resta finché le regole di ciclo di vita del bucket non lo eliminano. Le chiavi non compaiono mai su una riga di comando né in ciò che il backup stampa.

When the ClickHouse part of a run fails, the run ends with an error, and Server Setup shows the backup as failing: it says PostgreSQL was backed up but the ClickHouse backup failed.

Per ripristinare ClickHouse insieme a PostgreSQL, esegui `npm run restore -- --with-clickhouse`. L'esportazione viene ripristinata in un nuovo database ClickHouse, che solo dopo prende il posto di quello di OneUptime; quest'ultimo viene conservato come `oneuptime_old_<time>`, senza le sue viste materializzate. Se un passaggio non riesce, il database di ClickHouse resta com'era. Quando i dati ripristinati ti soddisfano, elimina quello vecchio con il comando che il ripristino stampa alla fine.

Per ripristinare invece un backup nativo, esegui `npm run restore -- --clickhouse-native-restore`: viene ripristinato allo stesso modo. Il backup annota dove è finito, senza le sue chiavi, accanto al dump in `Backups/clickhouse-<date>T<time>Z-v<version>/native-backup.txt`, quindi uno in S3 viene ripristinato con le chiavi di `CLICKHOUSE_BACKUP_DESTINATION`. Anche `--with-clickhouse` lo ripristina quando il backup non ha un'esportazione. Per ripristinarne uno da un altro luogo, indicalo: `npm run restore -- --clickhouse-native-restore="File('clickhouse-2026-12-01T0215Z-v18.3.0/')"`.

To restore PostgreSQL, keep PostgreSQL running and set `DATABASE_RESTORE_*` in `config.env` (leaving `DATABASE_RESTORE_PASSWORD` empty reuses `DATABASE_PASSWORD`). Then run `npm run restore` (or `bash restore.sh`): it restores the newest backup in the `Backups` folder, and before it asks, it shows when that backup was made, how old it is, its size and the version that made it, and lists the five newest. To restore another one, name it: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, or set `DATABASE_RESTORE_FILENAME` to its name. Backups an older release named `db-<day of the month>.backup` restore the same way. Before it asks, it also checks that `ENCRYPTION_SECRET` is the key the backup was encrypted with, and stops when it is not: set `ENCRYPTION_SECRET` to the value it had on the installation that made the backup, then run it again.

The restore stops OneUptime itself, and starts it again at the end, so leave it running. Before it changes anything, it saves the database as it is to `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` skips this). It restores the backup into a new database, brings that up to the version of OneUptime installed, and only then puts it in the place of OneUptime's database, which it keeps as `oneuptimedb_old_<time>`. If a step fails, it says which, and OneUptime's database stays as it was. Once you are happy with the restored data, drop the old database with the command the restore prints at the end.

A backup restores onto the version of OneUptime that made it, or a newer one. To go back to an older version, set `APP_TAG` in `config.env` to it and run `npm run update` first, then restore a backup that version made. With PostgreSQL of your own (`DATABASE_RESTORE_HOST`), its user needs the right to create databases (`ALTER USER <user> CREATEDB;`), and has to own OneUptime's database or be a superuser.

> [!CAUTION]
> `restore.sh` replaces the whole database with the backup: whatever changed since the backup was made is gone from OneUptime. It asks before it starts; check the backup and the database name it shows.

## Esegui solo ciò che ti serve

Molti server eseguono OneUptime per un solo compito, come sorvegliare siti web e pubblicare una pagina di stato. Un amministratore principale può disattivare i prodotti che nessuno usa, per tutti i progetti del server in una volta, in **Impostazioni > Prodotti** nell'Admin Dashboard.

- Le **preimpostazioni** regolano tutti gli interruttori con un clic: **Monitoraggio e pagine di stato** mantiene Monitor, Incidenti, Reperibilità, Pagine di stato e Manutenzione programmata; **Risposta agli incidenti** aggiunge Avvisi, SLOs, Flussi di lavoro e Runbook; **Tutto** mantiene ogni prodotto. **Scegli i prodotti uno per uno** attiva o disattiva un singolo prodotto. Utenti, Team e Impostazioni del progetto sono sempre attivi.
- Un prodotto disattivato sparisce dal menu **Prodotti** di ogni progetto, dalla Home e dalla ricerca, e **Impostazioni del progetto > Prodotti** lo mostra come disattivato. Un link a una delle sue pagine dice che il prodotto è disattivato su questo server e chi può attivarlo.
- L'API, i flussi di lavoro e le app di Slack, Microsoft Teams e Mattermost rifiutano di creare, modificare o eliminare i record del prodotto, e Chiedi all'IA lo esclude. La lettura funziona ancora, perché i prodotti che restano attivi mostrano record di altri: un incidente nomina i suoi monitor.
- OneUptime AI non avvia alcun lavoro sul prodotto: nessuna indagine, bozza di post-mortem, correzione, correzione del codice o insight. Finché Runbook è disattivato, un runbook continua a essere avviato dalla propria pianificazione, dal proprio webhook e dalle proprie regole, e nient'altro ne avvia uno: né una persona, né la correzione automatica, né OneUptime AI, né un playbook di sicurezza.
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

Restano in esecuzione sei servizi: `ingress`, `app`, `probe-1`, `postgres`, `clickhouse` e `valkey`. ClickHouse resta, perché i monitor vi conservano i loro risultati e i loro log. Su Kubernetes, imposta `products.onThisServer: monitoring-and-status-pages`, `telemetry.disableIngestion: true` e `globalRunner.enabled: false` nei tuoi valori Helm.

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

Su un server in cui Docker ha meno di 16 GB di memoria, `npm start` dà a ogni servizio un proprio limite di memoria e lo scrive in `config.env`. Un momento di carico fa allora lavorare un servizio entro il proprio limite, invece di lasciare senza memoria l'intero server. Con gli shared buffers di PostgreSQL, i limiti arrivano insieme a circa quattro quinti della memoria, e `npm start` mostra ciò che ha impostato.

| Impostazione | Cosa limita | Quota della memoria | Almeno |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | L'heap Node.js di `app`, in MB | 1/4 | 1536 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in byte | 1/3 | 1024 MB |
| `VALKEY_MAX_MEMORY` | Valkey | 1/16 | 256 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | L'heap Node.js di `probe-1`, in MB | 1/16 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | Tutto `probe-1`: il suo processo Node.js e i browser delle sue esecuzioni sintetiche | — | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | L'heap Node.js di `ingress`, in MB | 1/20 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | L'heap Node.js di `global-runner`, in MB | 1/20 | 384 MB |

`GLOBAL_PROBE_1_MEMORY_LIMIT` vale 2048 MB su ogni server in cui viene impostato: spazio per la sonda e un'esecuzione sintetica fino a 1,5 GiB, così `probe-1` fa le sue esecuzioni sintetiche una alla volta, come dice il suo log all'avvio. Non rientra nei quattro quinti, perché il browser di un'esecuzione, di solito da 600 a 900 MiB, occupa la sua memoria solo finché l'esecuzione dura. Finché `config.env` imposta `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY` o `GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES`, `npm start` non dà alcun limite a `probe-1`, e lo segnala a ogni avvio: un `config.env` della versione 18.3.0 o precedente li imposta a `4` e `1610612736`, quattro esecuzioni insieme fino a 1,5 GiB ciascuna, che 2048 MB non possono contenere. Svuota entrambi perché il limite venga impostato.

`npm start` fills a setting that is empty or missing, and keeps a value you set: a setting you empty is sized again at the next start. Con 16 GB o più non ne imposta nessuna, e ogni servizio mantiene il proprio valore predefinito. Non ne imposta nessuna nemmeno con l'overlay a bassa RAM, che limita da sé ogni container. Un'installazione precedente a queste impostazioni ha `VALKEY_MAX_MEMORY=2gb` in `config.env`, che `npm start` mantiene: quando segnala che i limiti insieme occupano una parte eccessiva della memoria, svuota quell'impostazione.

`npm start` also writes the memory it sized the limits for into `config.env`, as `ONEUPTIME_MEMORY_SIZED_FOR`. When Docker's memory moves by more than 5%, as when you resize the server, it sizes again each limit that still has the value it wrote. With 16 GB or more, and without the scale overlay, it empties them, so each service takes its own default again. It prints each limit it changed. A limit you changed stays as you set it; when it is less than half of what `npm start` would give it, `npm start` says so at every start.

Un servizio Node.js che ha bisogno di più del suo limite si ferma con `JavaScript heap out of memory` nei log e si riavvia. Se continua a riavviarsi, `npm run doctor` indica l'impostazione da aumentare. ClickHouse rifiuta una query che lo porterebbe oltre il suo limite, e un Valkey pieno rifiuta le scritture, che i mittenti della telemetria ritentano. `probe-2` takes `GLOBAL_PROBE_2_NODE_MAX_HEAP_MB`, which `npm start` leaves to you.

With the scale overlay, `npm start` sizes the limits on every server, 16 GB or more too, and the heaps of the overlay's `worker` and `telemetry-writer` services with them. Its Valkey takes `SCALE_VALKEY_MAX_MEMORY`, 4 GB when empty, instead of `VALKEY_MAX_MEMORY`, and PostgreSQL 1 GB of shared buffers. So the others take smaller shares, a heap once for each replica, and ClickHouse takes what is left of 85% of the memory. No heap gets more than 8096 MB, the images' own default.

| Setting | What it limits | Share of the memory | At least |
| --- | --- | --- | --- |
| `APP_NODE_MAX_HEAP_MB` | The Node.js heap of `app`, in MB | 1/8 | 1536 MB |
| `WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `worker`, in MB | 1/28 | 512 MB |
| `CRITICAL_WORKER_NODE_MAX_HEAP_MB` | The Node.js heap of each `critical-worker`, in MB | 1/28 | 512 MB |
| `TELEMETRY_WRITER_NODE_MAX_HEAP_MB` | The Node.js heap of each `telemetry-writer`, in MB | 1/40 | 384 MB |
| `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE` | ClickHouse, in bytes | The rest of 85% | 1024 MB |
| `GLOBAL_PROBE_1_NODE_MAX_HEAP_MB` | The Node.js heap of `probe-1`, in MB | 1/32 | 384 MB |
| `GLOBAL_PROBE_1_MEMORY_LIMIT` | All of `probe-1`: its Node.js process and its synthetic checks' browsers | 1/8 | 2048 MB |
| `INGRESS_NODE_MAX_HEAP_MB` | The Node.js heap of `ingress`, in MB | 1/40 | 384 MB |
| `GLOBAL_RUNNER_NODE_MAX_HEAP_MB` | The Node.js heap of each `global-runner`, in MB | 1/40 | 384 MB |

On a 16 GB server with both tiers at their two replicas, the limits come to 85% of the memory. `probe-1` runs one synthetic check at a time on a 16 GB server, two at once on 32 GB, and four on 64 GB. When `WORKER_REPLICAS` or `TELEMETRY_WRITER_REPLICAS` runs more replicas and takes the limits past nine tenths of the memory, `npm start` names the setting to lower. Take the overlay out on a server of 16 GB or more, and `npm start` empties the limits it wrote.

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

`npm start`, `npm run update` and the other npm scripts add the overlay while `config.env` names it, with a `docker-compose.override.yml` after it when you keep one. `SERVER_PRODUCTS=monitoring-and-status-pages` gives every project the products the overlay is sized for: monitoring, status pages, incidents and on-call. Telemetry ingestion stays off with the overlay, whatever `SERVER_PRODUCTS` says.

Where Docker has less than 8 GB, the installer asks whether to run this profile, and so does `npm start` in a terminal: the answer goes in `config.env`, and `ONEUPTIME_COMPOSE_OVERLAY=none` keeps a no, so neither asks again. To run the full stack, set `ONEUPTIME_COMPOSE_OVERLAY=none`, and `SERVER_PRODUCTS` to the products you want, then run `npm start`. A `config.env` that names the overlay in `COMPOSE_FILE`, as this guide used to say, keeps working.

### Overlay di scala e profili opzionali (server da 16+ GB)

Sovrapponi `docker-compose.scale.yml` per aumentare i limiti di memoria di PostgreSQL, ClickHouse e Valkey e isolare opzionalmente i livelli dedicati `worker`, `telemetry-writer` e `pgbouncer` tramite profili Docker Compose:

```ini title="config.env"
COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml
COMPOSE_PROFILES=worker,telemetry-writer,pgbouncer
DISABLE_QUEUE_WORKERS=true
TELEMETRY_WRITER_URL=http://telemetry-writer:3002
DATABASE_HOST=pgbouncer
DATABASE_PORT=6432
```

Put these in `config.env`, keeping only the profiles you use and their settings from the table below, then run `npm start`. `npm start` and `npm run update` run Compose with `config.env`, so both keep the overlay and its profiles. `COMPOSE_PROFILES` lists every profile you use: with the bundled ClamAV, `COMPOSE_PROFILES=clamav,worker`. They keep a `docker-compose.override.yml` too: Compose reads it by itself only while `COMPOSE_FILE` is unset, so they add it after the files `COMPOSE_FILE` names.

| Profilo | Cosa aggiunge | Impostazioni corrispondenti in `config.env` |
| --- | --- | --- |
| `worker` | Worker dedicati per le code BullMQ (`WORKER_REPLICAS`, predefinito `2`). | Imposta `DISABLE_QUEUE_WORKERS=true` così che `app` gestisca solo API/UI/ingestione. |
| `telemetry-writer` | Livello di scrittura fan-in ClickHouse a dimensione fissa (`TELEMETRY_WRITER_REPLICAS`, predefinito `2`). | Imposta `TELEMETRY_WRITER_URL=http://telemetry-writer:3002`. |
| `pgbouncer` | Pooler di connessioni transazionali PgBouncer sulla porta interna `6432`. | Imposta `DATABASE_HOST=pgbouncer` e `DATABASE_PORT=6432`. |

`npm start` stops before it starts anything while `config.env` hands work to a tier that would not run, and says what to add: `DISABLE_QUEUE_WORKERS=true` with no `worker` service would leave the queues to nobody, so no notification would be sent and no scheduled job run. When a tier runs on another server, such as workers that share this server's Valkey, name it in `config.env`, as in `ONEUPTIME_TIERS_ON_OTHER_HOSTS=worker`.

I container `worker` avviano solo i worker delle code (`APP_ROLE=worker`), e i container `telemetry-writer` solo gli endpoint di telemetria (`APP_ROLE=telemetry-writer`): nessuno dei due serve l'API, l'interfaccia o la documentazione, né ascolta OTLP su gRPC o MQTT. Perché uno di essi avvii anche API, interfaccia e documentazione, imposta `WORKER_APP_ROLE=all` o `TELEMETRY_WRITER_APP_ROLE=all` in `config.env`.

With the overlay, `npm start` sizes each service's memory limit to the server, the heaps of `worker` and `telemetry-writer` included, as the memory limits section above says.

You can also fine-tune datastore limits directly in `config.env` via `POSTGRES_SHARED_BUFFERS`, `POSTGRES_EFFECTIVE_CACHE_SIZE`, `POSTGRES_MAX_CONNECTIONS`, `POSTGRES_WORK_MEM`, `POSTGRES_MAINTENANCE_WORK_MEM`, `POSTGRES_AUTOVACUUM_WORK_MEM`, `POSTGRES_AUTOVACUUM_MAX_WORKERS`, `CLICKHOUSE_MAX_CONCURRENT_QUERIES`, `CLICKHOUSE_MAX_SERVER_MEMORY_USAGE_RATIO`, `CLICKHOUSE_MARK_CACHE_SIZE`, `CLICKHOUSE_INDEX_MARK_CACHE_SIZE`, and Valkey's memory: under this overlay that is `SCALE_VALKEY_MAX_MEMORY` (`4gb` when empty), not `VALKEY_MAX_MEMORY`.

To keep the overlay and its profiles on through `npm start` and `npm run update`, set them in `config.env`: `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml`, and `COMPOSE_PROFILES` with the profiles you run, such as `worker,pgbouncer`. `config.example.env` lists every setting the overlay reads.

## Put OneUptime's data on its own disk

PostgreSQL, ClickHouse, Valkey and ClamAV keep their data in Docker volumes, under Docker's data root: `/var/lib/docker` unless you moved it. On most cloud servers that is on the small system disk, even when a larger disk is attached for data, so OneUptime fills the system disk and leaves the larger one empty. `npm start` warns when Docker's data root is on a disk under 100 GB while a larger one is mounted, and `npm start` and `npm run doctor` warn when less than a fifth of its disk is free. To see where Docker keeps its data, and how much room that disk has:

```bash
df -h "$(docker info --format '{{.DockerRootDir}}')"
```

These steps move Docker's data root, and OneUptime's data with it, to a disk mounted at `/data`: put your disk's mount point in its place. OneUptime is down from the first step until it starts again, and the copy takes longer the more data there is. If Docker uses the containerd image store, images stay in `/var/lib/containerd`, on the system disk: OneUptime's data moves all the same. On a new server there is nothing to copy: before the first `npm start`, set `data-root` as the third step says, then run `sudo systemctl restart docker`.

:::steps
### Stop OneUptime and Docker

In the `oneuptime` folder:

```bash
npm stop
sudo systemctl stop docker docker.socket
```

### Copy Docker's data to the disk

```bash
sudo mkdir -p /data/docker
sudo rsync -aHAX --numeric-ids /var/lib/docker/ /data/docker/
sudo mv /var/lib/docker /var/lib/docker.old
```

`rsync` keeps each file's owner and permissions: install it first if the server lacks it. The old data root stays, renamed, until OneUptime runs from the new one.

### Point Docker at it

Set `data-root` in `/etc/docker/daemon.json`. If the file is not there, create it with this:

```json title="/etc/docker/daemon.json"
{
  "data-root": "/data/docker"
}
```

If it is, add the `data-root` line inside its braces, with a comma between it and the line before it.

### Start Docker and OneUptime

```bash
sudo systemctl start docker
docker info --format '{{.DockerRootDir}}'
npm start
```

The second command prints `/data/docker`. If Docker or OneUptime does not start, put things back as they were: run `sudo systemctl stop docker docker.socket`, take the `data-root` line out of `/etc/docker/daemon.json`, run `sudo mv /var/lib/docker.old /var/lib/docker` and `sudo systemctl start docker`, then `npm start`.

### Delete the old copy

Once OneUptime shows your monitors, incidents and telemetry as before:

```bash
sudo rm -rf /var/lib/docker.old
```
:::

### Grow the disk

When the disk Docker keeps its data on fills, a cloud server can grow it in place while OneUptime runs. Enlarge the disk in your provider's console, then grow its partition and its file system on the server. To see which they are:

```bash
df -hT "$(docker info --format '{{.DockerRootDir}}')"
lsblk
```

For an ext4 file system on partition 1 of `/dev/nvme0n1`:

```bash
sudo growpart /dev/nvme0n1 1
sudo resize2fs /dev/nvme0n1p1
```

For XFS, grow the file system with `sudo xfs_growfs` and its mount point instead, such as `sudo xfs_growfs /`. A disk with no partitions needs only its file system grown. With LVM, grow the partition, then the physical volume and the logical volume with its file system, such as `sudo pvresize /dev/sda2` and `sudo lvextend -r -l +100%FREE /dev/mapper/rl-root`. `growpart` comes with the `cloud-guest-utils` package (`cloud-utils-growpart` on RHEL-based systems).

## Aggiornare OneUptime

Fai prima un backup, poi esegui:

```bash
git checkout release
npm run update
```

`npm run update` aggiunge al tuo `config.env` le nuove impostazioni di `config.example.env` (i tuoi valori restano), scarica le nuove immagini e riavvia OneUptime. Come `npm start`, termina con **OneUptime is up!**

Al riavvio, Docker dà all'app un minuto per fermarsi. L'app lo usa per completare i job in background che sta eseguendo e per salvare i dati che tiene in memoria. Un job ancora in esecuzione verso la fine di quel minuto viene fermato, e la coda lo riavvia dopo qualche minuto.

Prima di scaricare, `npm run update` controlla che il disco dove Docker tiene le sue immagini abbia spazio per quelle nuove: all'incirca quanto occupano le immagini di OneUptime in esecuzione adesso, più 2 GB per i database. Se ce n'è meno, si ferma prima di cambiare qualsiasi cosa e dice quanto liberare; `ONEUPTIME_SKIP_DISK_CHECK=true npm run update` aggiorna comunque. Quando la nuova release è avviata, rimuove le immagini delle release precedenti che nessun container usa, così non riempiono il disco un aggiornamento dopo l'altro. Rimuove solo le immagini di OneUptime e quelle eseguite da questa installazione, mai un'immagine usata da un container e mai un volume. Per tenerle, esegui `npm run update -- --keep-old-images` oppure imposta `ONEUPTIME_KEEP_OLD_IMAGES=true` in `config.env`. `npm run cleanup` le rimuove ogni volta che lo esegui.

Passare a una nuova versione major (dalla 13 alla 14, per esempio) può richiedere di più: leggi [Aggiornamento di OneUptime](/docs/installation/upgrading) prima di iniziare.

`APP_TAG=release` in `config.env` scarica sempre l'ultima release della Community Edition. Per restare su una versione, imposta `APP_TAG` sul suo numero, per esempio `14.0.22`. Per la Enterprise Edition, i tag sono `enterprise-release` e `enterprise-14.0.22`.

To follow the stable channel instead, set `APP_TAG=stable` (`enterprise-stable` for the Enterprise Edition) and run `npm run update`: this folder then follows the `stable` branch, which holds the newest release that has been out for a week with no fix release. [Release channels](/docs/installation/upgrading#release-channels) says more.

To move to one release and stay on it, run `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: it checks out that release's files and sets `APP_TAG` to it, so the release's images run with its own files. `npm run update` stops before it changes anything when the update would skip a major version, and prints this command for each major version in turn.

A setting still at a default a later release changed on purpose is no value of yours: `npm run update` sets the new default, or says what changed where the new default changes what OneUptime does, as [Settings whose default changed](/docs/installation/upgrading#settings-whose-default-changed) lists. `ONEUPTIME_KEEP_OLD_DEFAULTS` in `config.env` keeps the settings it names.

Before it backs anything up or pulls an image, `npm run update` lists the breaking changes between the release that runs and the one it moves to, with the title each release's notes give them, and at a terminal asks whether to go on, as [Breaking changes between releases](/docs/installation/upgrading#breaking-changes-between-releases) says.

### Move PostgreSQL to a newer major version

A new install runs PostgreSQL 17: `npm start` sets `POSTGRES_VERSION=17` in `config.env` before PostgreSQL first starts. An install whose `config.env` has no `POSTGRES_VERSION`, as every install made before it, runs PostgreSQL 15, which reaches its end of life on 11 November 2027: OneUptime Health warns from six months before that day. PostgreSQL does not start on data another major version made, so a new image is not enough: the data moves with a dump and a restore, which `npm run upgrade-postgres` does. Back up first, then run it in the `oneuptime` folder:

```bash
npm run backup
npm run upgrade-postgres
```

It stops OneUptime, dumps the database with PostgreSQL 15 into the backups folder, starts PostgreSQL 17 on a new volume, `oneuptime_postgres-17`, restores the dump into it and counts the rows of every table on both sides. When they match, it sets `POSTGRES_VERSION=17` and `POSTGRES_VOLUME=postgres-17` in `config.env` and starts OneUptime on PostgreSQL 17. When a step fails, it removes the new volume and starts OneUptime again on PostgreSQL 15 and the `oneuptime_postgres` volume, which hold your data as they did.

- OneUptime is down while it runs, for as long as the dump and the restore take.
- The disk needs room for the dump and for a second copy of the database.
- On a server with no way to Docker Hub, load the `postgres:17` image with `docker load` first.
- With a PostgreSQL of your own (`DATABASE_HOST`), it changes nothing: upgrade yours as its provider describes.
- The standalone quickstart has no `npm run upgrade-postgres`: `compose.quickstart.yml` runs PostgreSQL 15.

The `oneuptime_postgres` volume and the dump stay. Once OneUptime works on PostgreSQL 17, remove the volume with `docker volume rm oneuptime_postgres`. After the move, going back to a release from before `POSTGRES_VERSION`, with `npm run rollback` or `ONEUPTIME_UPDATE_TO`, stops with nothing changed: that release would start PostgreSQL 15 on the old volume, without what was written since.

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

After `npm run upgrade-postgres`, PostgreSQL's data is in the `oneuptime_postgres-17` volume, and `oneuptime_postgres` keeps the data from before the move until you remove it.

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

Elenca cosa non va, prima il più grave, ogni riga con la correzione esatta, e termina con **Everything looks right.** o con il numero di cose da sistemare. Controlla ogni container e mostra le ultime righe del log di quelli che non sono in esecuzione, `config.env`, che `HOST` raggiunga questo server e che un proxy davanti a esso inoltri il nome host e `X-Forwarded-Proto`, il certificato quando `PROVISION_SSL` è attivo e lo spazio libero su disco. Chiede anche a OneUptime cosa vede di sé: PostgreSQL, ClickHouse e Valkey, le migrazioni, le code, la versione e i passaggi di configurazione del server, come l'email e le sonde. Le righe segnate con • sono utili da sapere ma non sono un errore, e non vengono contate: quali prodotti sono disattivati su questo server, e dove è stato deciso. Un nome in `SERVER_PRODUCTS` che OneUptime non conosce è segnato con ! come da controllare. `npm start` termina con gli stessi controlli e dice solo cosa richiede attenzione. The doctor also warns when Docker does not start at boot, so OneUptime would not come back after a reboot, and marks with • a server where it cannot tell.

When a start fails, because Docker Compose could not start a container or OneUptime did not answer in time, `npm start` runs the doctor before it stops: the last thing on screen is what is wrong, with the fix. It still ends with an error, so a script that runs `npm start` stops too. `npm run update` ends with `npm start`, so the same goes for an update.

When OneUptime is not ready, the doctor asks the app what it sees of itself from inside its container, so the answer does not depend on the ingress. When the app is not running, it checks each database from its own container instead: whether PostgreSQL accepts the `DATABASE_PASSWORD` in `config.env`, and if not why, whether Valkey answers and how full it is, and whether ClickHouse answers.

Free disk is checked where Docker keeps its images and, from inside each database's container, on the disk its volume is on, so a volume on another disk and Docker Desktop's virtual machine are checked too. When a disk is nearly full, the fix is `npm run cleanup`, which removes the images of earlier OneUptime releases that no container uses, and never a volume.

Per vedere anche gli errori recenti di ogni servizio, ciascuno con il nome del servizio:

```bash
npm run doctor -- --logs
```

It shows the errors of the last hour, each with its time. To read further back, add how far, such as `--since 6h` or `--since 2d`, or a date, such as `--since 2026-12-01`. An error message in OneUptime that gives a reference names the command that finds it, with the reference filled in. It prints each line that names the reference, with the lines its service logged just before and after, from the last 24 hours unless `--since` says otherwise:

```bash
npm run doctor -- --logs --reference 1a2b3c4d
```

To let the doctor make the fixes it safely can, run it with `--fix`:

```bash
npm run doctor -- --fix
```

It first fixes `config.env` as `npm start` would: a key or datastore password still at the placeholder from `config.example.env` gets a random value of its own. It keeps the old file as `config.env.bak-<date>-<time>` and writes the new one whole or not at all, so a full disk never leaves it half written. After its checks it names each other fix it can make, with its command, and makes it only when you answer yes:

- start a service that stopped, or has no container;
- recreate the services that use a value it changed in `config.env`;
- point the bundled probes at the ingress, when they call a port it is not published on;
- when a disk is nearly full, remove the images of earlier OneUptime versions that no container uses.

In a script, `npm run doctor -- --fix --yes` makes them all without asking. `--fix` never changes `DATABASE_PASSWORD`, `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `HOST`, `PROVISION_SSL` or `SERVER_PRODUCTS`, never removes a volume or any data, never runs, skips or undoes a migration, never moves OneUptime to an older version, and never switches to or from the low-RAM override. For those it says what to do.

Termina con il codice `1` quando qualcosa segnato con ✗ va sistemato, così uno script può eseguirlo. L'Admin Dashboard mostra cosa vede OneUptime di sé in cima a **Integrità di OneUptime**, e su Kubernetes lo stampa `HelmChart/Public/diagnose.sh`, che controlla anche l'indirizzo che le persone aprono e il suo certificato.

OneUptime's background jobs check what it sees of itself every 5 minutes, and keep what they find for 90 days. **Integrità di OneUptime** shows the last check, with since when each problem has been there and what cleared in the last 24 hours, and its History page shows the last 30 days: when each problem began, when it cleared, and each day's share of checks that found nothing to fix. The History also shows what changed on the server: each `app` or `worker` process that started, with the version it runs, each version change, each migration run, and each save of the server settings, with the names of the settings and who saved them, never their values. A problem that began within 2 hours after a version change, a settings change or a migration run is shown with it. If the last check is more than 15 minutes old, both pages say so: check that the `app` service, or the `worker` service of the scale overlay, is running. Re-check on the page, `npm run doctor` and `diagnose.sh` always check right away.

All'avvio, l'app aspetta PostgreSQL, Valkey e ClickHouse finché ognuno risponde, invece di riavviarsi. A ogni nuovo tentativo, il suo log dice quale aspetta, perché e cosa controllare. Il doctor mostra la stessa causa:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Correggi ciò che la riga indica, poi esegui `npm start`. Per far fermare l'app dopo un certo tempo, imposta `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `config.env` a quel tempo in millisecondi.

Un errore che il codice dell'app non intercetta ferma l'app, e Docker la riavvia: l'app non può sapere che cosa l'errore ha lasciato a metà. Prima di fermarsi, si prende fino a 10 secondi per completare ciò che può. Il suo log contiene allora una riga che inizia con `Uncaught exception` e dice in quale punto del codice è avvenuto l'errore. `npm run doctor -- --logs` la mostra. Per far restare invece l'app in esecuzione dopo un errore del genere, imposta `EXIT_ON_UNCAUGHT_EXCEPTION=false` in `config.env`.

### Read it from a script

For a script, a scheduled check or a support ticket, the doctor prints its run as one JSON document, and exits with the code it exits with without it:

```bash
npm run --silent doctor -- --json
```

`--silent` keeps npm's own first lines out of the output. The document follows `Scripts/Install/DoctorReport.schema.json` in the `oneuptime` folder:

| Field | What it holds |
| --- | --- |
| `schemaVersion` | `1`. |
| `tool` | `npm-run-doctor`, `diagnose-sh` for `diagnose.sh` on Kubernetes, or `quickstart-doctor` for the standalone quickstart's doctor. |
| `version` | The version OneUptime said it runs, or `null` when it did not answer. |
| `checkedAt` | When the doctor ran, in UTC. |
| `target` | What it checked: `kind` (`docker-compose`, `docker-compose-quickstart` or `kubernetes`), with the folder and `HOST`, or the context, namespace, release and host. |
| `findings` | Each finding: its `id`, its `level` (`fix`, `warn`, `note` or `ok`), its `source` (`server` for what OneUptime found of itself, `host` for the doctor's own checks), its `component`, its `title`, its `fix` (or `null`) and its `details`. |
| `skipped` | Each check that could not run, with why: its `id`, `source`, `component`, `title` and `fix`. |
| `summary` | The line the doctor ends with. |
| `exitCode` | `0`, `1` or `2`: the code it exits with. |

Each finding's `id`, such as `disk-low` or `setup-email`, stays the same from version to version, whatever its words say, so match on it, never on `title`. OneUptime's own findings keep the id OneUptime gives them. While `schemaVersion` is `1`, fields and ids may be added, and none is renamed or removed.

For a cron job that should mail only when something is wrong:

```bash
npm run --silent doctor -- --quiet
```

It prints nothing when all is well, and otherwise what needs attention, worst first, each with its fix. `--fix` does not run with `--json` or `--quiet`, as it asks before each fix. On Kubernetes, `diagnose.sh --json` and `diagnose.sh --quiet` do the same, and on the standalone quickstart its doctor does, with `-T` so Docker Compose gives it no terminal: `docker compose -f compose.quickstart.yml run --rm -T doctor --json`.

## Watch OneUptime from outside

OneUptime tells its master admins when its email, its probes or its databases fail, but it tells them from inside. When the server stops, or PostgreSQL, Valkey or the background workers do, nothing inside it can tell anyone. So watch it from somewhere else too: from OneUptime Cloud, from a second OneUptime, or from any uptime service.

### Send a heartbeat

A heartbeat is a request OneUptime sends every minute while it is well: PostgreSQL, ClickHouse and Valkey answer, and a server takes its background jobs. When any of them stops, so do the requests, and whoever watches them is told.

1. On OneUptime Cloud or another OneUptime, [create an Incoming Request monitor](/docs/monitor/incoming-request-monitor#creating-an-incoming-request-monitor) that goes offline when no request comes in, as in [Alert when pings stop](/docs/monitor/incoming-request-monitor#mark-as-offline-if-no-heartbeat-in-10-minutes-a-dead-mans-switch). Copy its heartbeat URL.
2. Put the URL in `config.env`:

   ```bash title="config.env"
   SELF_HEARTBEAT_URL=https://oneuptime.com/heartbeat/YOUR_SECRET_KEY
   ```

3. Run `npm start`.

On the standalone quickstart, put the same line in the `.env` file beside `compose.quickstart.yml`, and run `docker compose -f compose.quickstart.yml up -d` again.

Each request is a POST of the OneUptime version the server runs, and nothing else. The top of **OneUptime Health** in the Admin Dashboard shows when the last one was sent and what the URL answered. With `SELF_HEARTBEAT_URL` empty, OneUptime sends none.

The requests carry no secret header, so create the monitor in a project that does not [require a secret on every request](/docs/monitor/incoming-request-monitor#require-a-secret-on-every-request): one that does answers them `401`.

### Check its address

`https://<HOST>/status/health` answers `200` while nothing on **OneUptime Health** needs fixing, and `503` while something does, or while OneUptime cannot tell. It needs no sign-in, so it says no more than `ok`, `degraded` or `unknown`. Point an HTTP monitor at it. To watch one part at a time:

| Address | Answers `200` while |
| --- | --- |
| `/status/health` | Nothing on **OneUptime Health** needs fixing. |
| `/status/ready` | The app is ready, and reaches PostgreSQL and Valkey. |
| `/status/database` | PostgreSQL answers. |
| `/status/global-cache` | Valkey answers. |
| `/status/analytics-database` | ClickHouse answers. |

An address answers only while the server does: when the whole server is down, only the heartbeat's silence says so. Use both.

OneUptime's background jobs check what it sees of itself every 5 minutes, and keep what they find for 90 days. **OneUptime Health** shows the last check, with since when each problem has been there and what cleared in the last 24 hours, and its History page shows the last 30 days: when each problem began, when it cleared, and each day's share of checks that found nothing to fix. The History also shows what changed on the server: each `app` or `worker` process that started, with the version it runs, each version change, each migration run, and each save of the server settings, with the names of the settings and who saved them, never their values. A problem that began within 2 hours after a version change, a settings change or a migration run is shown with it. If the last check is more than 15 minutes old, both pages say so: check that the `app` service, or the `worker` service of the scale overlay, is running. Re-check on the page, `npm run doctor` and `diagnose.sh` always check right away.

As it starts, the app waits for PostgreSQL, Valkey and ClickHouse until each one answers, instead of restarting. Each time it tries again, its log says which one it waits for, why, and what to check. The doctor shows the same cause:

```text
Waiting for Valkey at valkey:6379: authentication failed (WRONGPASS). Check VALKEY_PASSWORD in config.env (Helm: valkey.auth.password, or externalValkey.password or its existingSecret). Trying again in 20 s.
```

Fix what the line names, then run `npm start`. To have the app stop after a time instead, set `DATASTORE_BOOT_WAIT_TIMEOUT_MS` in `config.env` to that time in milliseconds.

An error that the app's code does not catch stops the app, and Docker starts it again: the app cannot know what the error left half done. Before it stops, it takes up to 10 seconds to finish what it can. Its log then has a line that starts with `Uncaught exception` and says where in the code the error happened. `npm run doctor -- --logs` shows it. To keep the app running after such an error instead, set `EXIT_ON_UNCAUGHT_EXCEPTION=false` in `config.env`.

## Risoluzione dei problemi

Inizia da `npm run doctor`: indica la maggior parte dei problemi qui sotto, con la loro correzione.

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
`npm start` runs the doctor when it ends this way, and prints what it finds below the message: the service that is not ready, the last lines of its log, and the fix. To run it again, in the `oneuptime` folder:

```bash
npm run doctor
```

Il controllo con cui termina `npm start` si è arreso prima che OneUptime rispondesse. Il primo avvio può durare più di quanto il controllo aspetti, mentre si scaricano le immagini e si creano i database. Guarda cosa è in esecuzione e leggi i log:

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

Quando un ordine fallisce, l'app registra un errore che inizia con `CoreSSL:EnsurePrimaryHostCertificate`, seguito dal motivo:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep -A 5 CoreSSL
```
:::

:::details La sonda inclusa risulta Disconnesso dopo che hai spostato la porta dell'ingress
L'Admin Dashboard elenca la sonda in **Impostazioni > Condiviso con tutti i progetti > Sonde globali**. Raggiunge OneUptime su `GLOBAL_PROBE_1_ONEUPTIME_URL`, che per impostazione predefinita è `http://localhost` (porta 80). `npm start` lo sposta sulla porta dell'ingress finché punta a `localhost`. Se lo hai impostato su un altro indirizzo, o hai avviato OneUptime con la Docker CLI, impostalo sulla nuova porta dell'ingress, per esempio `http://localhost:8080`, e riavvia OneUptime.
:::

:::details You need one service's DEBUG lines
In the Admin Dashboard, open **Integrità di OneUptime > Log di diagnostica** and raise the log level of one service: the app, the worker, the telemetry writer, the global probes or the global Runner. Choose a level and for how long: 15 minutes, 1 hour or 4 hours. Nothing restarts, so what you are debugging stays as it is. The app, the worker and the telemetry writer log at that level within 10 seconds; the bundled probes and the global Runner do from their next check-in, within a minute. Each goes back to `LOG_LEVEL` by itself when the time is up, or when you choose **Back to LOG_LEVEL now**. **Log dell'istanza** records who raised which level, and when it went back. DEBUG lines can hold sensitive data, so raise the level only as long as you need it.

To keep one service at a level of its own, set its variable in `config.env` and run `npm start`: `APP_LOG_LEVEL`, `GLOBAL_PROBE_1_LOG_LEVEL`, `GLOBAL_PROBE_2_LOG_LEVEL` or `GLOBAL_RUNNER_LOG_LEVEL`, and with `docker-compose.scale.yml`, `WORKER_LOG_LEVEL` and `TELEMETRY_WRITER_LOG_LEVEL`. Empty, each follows `LOG_LEVEL`.
:::

:::details An error message gives a reference
The reference, such as `1a2b3c4d`, is the start of the id of the request that failed, and OneUptime's answer to that request names the whole id in its `X-Request-Id` header. The ingress and the app both write the id on their lines of the request: the ingress at the end of its access line, as `req=` and the id, and the app after the time and level of each line it writes while answering, as `[ref 1a2b3c4d]`. The app writes an error with its stack, on a line of its own that names the reference, so a search of both logs for the reference shows what failed and where:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app ingress | grep -i -A 20 1a2b3c4d
```

With `LOG_FORMAT=json`, each of the app's lines holds the reference in its `reference` field, and the whole id in `requestId`.

A proxy in front of OneUptime can send an id of its own in `X-Request-Id`, so that its logs name the same request. OneUptime keeps an id that starts with eight hexadecimal digits and goes on with up to 120 letters, digits, dots, dashes, underscores or colons, such as a UUID, and replaces any other id with one of its own.
:::

## Passi successivi

:::cards
- [Completare la configurazione del server](/docs/installation/self-hosting-guide#completare-la-configurazione-del-server): L'email, poi SMS e chiamate, ciascuno con una prova.
- [Guida rapida](/docs/introduction/quickstart): Il tuo primo monitor, la prima policy di reperibilità e la prima pagina di stato.
- [Aggiornamento di OneUptime](/docs/installation/upgrading): Cosa ti chiede ogni versione major.
- [Architettura self-hosted](/docs/self-hosted/architecture): Come si incastrano i componenti.
:::
