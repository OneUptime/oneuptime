# Guida all'hardening

Blinda un OneUptime self-hosted per una rete regolamentata o air-gapped: esegui i suoi container con il privilegio minimo di cui hanno bisogno, mantieni il suo traffico entro il tuo perimetro, e attiva i controlli che chiedono le revisioni di sicurezza. Ogni sezione indica l'impostazione che se ne occupa.

Non esiste un DISA STIG per OneUptime. Questa guida segue ciò che le revisioni STIG e SRG chiedono di solito a un'applicazione su Kubernetes, e indica dove un requisito è soddisfatto dalla tua piattaforma anziché da OneUptime. È il tuo valutatore a decidere cosa serve alla tua autorizzazione.

:::cards
- [Privilegio minimo](#eseguire-i-container-con-il-privilegio-minimo): Che cosa può fare ogni container, e quali possono fare di più e perché.
- [Rete](#mantenere-il-traffico-entro-il-tuo-perimetro): Nessuna connessione in uscita di sua iniziativa, e policy di rete.
- [Identità](#controllare-chi-accede): Single sign-on per tutti, due fattori, limiti di sessione.
- [FIPS 140](#crittografia-e-fips-140): Cosa usano le immagini di OneUptime, e dove va un modulo validato.
:::

## Eseguire i container con il privilegio minimo

Il chart Helm dà a ogni container ciò che gli serve e niente di più, senza nulla da impostare. I servizi di OneUptime girano con UID 1000, il gateway di ingresso con l'utente proprio di nginx e la sonda con UID 65532. Nessuno di loro gira come root, ottiene altri permessi mentre è in esecuzione o ha un token per l'API di Kubernetes. Girano con il profilo seccomp `RuntimeDefault`, su un file system radice in cui non possono scrivere. Un namespace che applica Pod Security `baseline` accetta tutti i pod del chart.

Alcuni container conservano di più, di proposito:

| Container | Che cosa conserva | Perché |
| --- | --- | --- |
| PostgreSQL e ClickHouse | Partono come root, poi passano a un utente proprio. | Per dare a quell'utente i dati che un'installazione ha già. |
| Runner globale | Il diritto di cambiare utente | Per eseguire ogni passaggio con un utente proprio. |

Per togliere anche questo, come richiede un namespace che impone Pod Security `restricted`, imposta un solo valore. Ogni passaggio gira allora con l'utente proprio del Runner:

```yaml title="values.yaml"
platform:
  preset: restricted
```

Su OpenShift imposta `openshift`, e su GKE Autopilot `gke-autopilot`. [Che cosa può fare ogni container](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#what-each-container-may-do) elenca tutti i container e il loro utente. Ciò che imposti nel `podSecurityContext` o nel `containerSecurityContext` di un servizio prevale sui valori del chart.

Il chart non imposta limiti di CPU, di proposito. Un container che raggiunge il suo limite viene fermato per il resto di ogni decimo di secondo, anche su un nodo senza carico, e tutte le richieste a cui sta rispondendo aspettano. Imposta `<service>.resources.limits.cpu` se una tua policy li richiede.

## Mantenere il traffico entro il tuo perimetro

- **Nessuna connessione in uscita di sua iniziativa.** Con i valori di [Installazione air-gapped](/docs/installation/air-gapped#installare-dal-tuo-registry), OneUptime non apre alcuna connessione fuori dalla tua rete finché qualcuno non configura un'integrazione. [Connessioni in uscita dalla tua rete](/docs/self-hosted/architecture#connessioni-in-uscita-dalla-tua-rete) le elenca tutte.
- **Policy di rete.** Il chart non crea alcuna `NetworkPolicy`. Scrivi le tue: consenti il traffico in entrata solo verso il gateway di ingresso, consenti ai servizi di raggiungersi tra loro e di raggiungere i database e il tuo DNS, e nega ogni altro traffico in uscita. Poi consenti il traffico in uscita per ogni integrazione che configuri, come il tuo server di posta.
- **Indirizzi privati.** Decidi cosa possono raggiungere monitor, webhook e flussi di lavoro all'interno della tua rete. Vedi [Accesso alla rete privata](/docs/self-hosted/private-network-access).
- Scansione antimalware nelle reti isolate: quando usi il ClamAV incluso (`clamav.enabled: true` o `COMPOSE_PROFILES=clamav`), punta `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR`) a un mirror interno di firme CVD (con `ssl.trustedCaBundle` o `TRUSTED_CA_CERTIFICATES_FILE` per i mirror HTTPS con una CA interna), oppure imposta `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) con firme precaricate in `clamav.existingSignaturesPvc`, così ClamAV non si connette mai a `database.clamav.net`.

## Cifrare il traffico in transito

- Termina TLS per l'indirizzo dell'installazione sul tuo load balancer o ingress, con un certificato della tua autorità di certificazione. L'installazione ne richiede uno a Let's Encrypt solo quando attivi `ssl.provision`.
- Lascia `ssl.skipVerification` disattivato. Disattiva i controlli dei certificati per ogni chiamata che fa l'installazione; fidati invece della tua autorità di certificazione interna, con `ssl.trustedCaBundle`. Vedi [Fidarsi della tua autorità di certificazione](/docs/self-hosted/private-network-access#fidarsi-della-tua-autorità-di-certificazione).
- Carica un certificato per ogni pagina di stato su un dominio proprio: senza, l'installazione lo richiede a Let's Encrypt. Vedi [Certificati delle pagine di stato](/docs/status-pages/branding-and-domains#certificati-ssl).

## Reggere l'afflusso

Una pagina di stato attira più visitatori quando qualcosa non funziona, proprio quando l'app è più impegnata. Il gateway di ingresso toglie quel carico all'app:

- **La micro-cache delle pagine di stato.** Il gateway conserva ciò che l'app risponde su una pagina di stato aperta a tutti, per i secondi che l'app consente, risponde da sé ai visitatori successivi, e continua a servirla mentre l'app si riavvia o va in errore. Non conserva nulla di una pagina privata, di una pagina protetta da password o da single sign-on, o di una pagina con una allowlist di IP, e nulla di ciò che è richiesto con un'intestazione `Authorization`. L'unica eccezione è il badge di stato incorporato di una pagina, che chiunque abbia il suo link può vedere: un badge che disattivi, o di cui rigeneri il token, si vede ancora al suo vecchio link per un massimo di 3 minuti. È attiva per impostazione predefinita: `NGINX_STATUS_PAGE_PROXY_CACHE=false` in `config.env`, o `nginx.statusPageProxyCache.enabled: false` nel chart Helm, la disattiva.
- **I file delle pagine stesse.** Il gateway conserva anche gli script, i fogli di stile e i font delle pagine di OneUptime il cui nome cambia con il contenuto, che l'app permette a chiunque di conservare per un anno, così le prime visite di una folla li caricano dal gateway, anche mentre l'app si riavvia.
- **Un limite di frequenza per indirizzo del visitatore.** `NGINX_EDGE_RATE_LIMIT=true` in `config.env`, o `nginx.edgeRateLimit.enabled: true` nel chart Helm, limita ogni indirizzo di visitatore a 60 richieste al secondo sulle API pubbliche delle pagine di stato e della Dashboard, più 120 in una volta, e oltre risponde `429`. `NGINX_EDGE_RATE_LIMIT_REQUESTS_PER_SECOND` e `NGINX_EDGE_RATE_LIMIT_BURST`, o `requestsPerSecond` e `burst`, cambiano i numeri. Attivalo solo dove il gateway vede l'indirizzo proprio di ogni visitatore: dietro un proxy o un load balancer che lo nasconde, tutti i visitatori condividono un unico limite. Vedi [Indirizzi dei visitatori](/docs/installation/docker-compose#indirizzi-dei-visitatori), e `nginx.service.externalTrafficPolicy` nel chart Helm.

## Controllare chi accede

- **Single sign-on.** Fai accedere le persone con SAML o OpenID Connect tramite il tuo provider di identità, in ogni edizione: vedi [SSO](/docs/identity/sso) e, per tutti i progetti in una volta, [SSO globale](/docs/identity/global-sso). Un provider di identità che accetta credenziali PIV o CAC le porta così in OneUptime.
- **Rendilo obbligatorio.** Attiva **Richiedi l'SSO per l'accesso** per l'intero server in **Admin Dashboard > Impostazioni > Single sign-on**: ogni progetto richiede allora l'SSO a tutti tranne che agli amministratori principali, e la pagina di accesso offre solo l'SSO.
- **Link di accesso.** La pagina di accesso offre di inviare alle persone via e-mail un link che le fa accedere senza password; l'autenticazione a due fattori resta valida. Disattiva **Consenti l'accesso con un link inviato via e-mail** in **Admin Dashboard > Impostazioni > Autenticazione** per togliere l'opzione dalla pagina e fermare i link già inviati. Vedi [Accedere con un link inviato via e-mail](/docs/introduction/your-account#accedere-con-un-link-inviato-via-e-mail).
- **Due fattori.** Chi accede con una password può aggiungere un'app di autenticazione o una chiave di sicurezza come secondo fattore.
- **Due fattori per gli amministratori principali.** Attiva **Richiedi l'autenticazione a due fattori a ogni amministratore master** in **Admin Dashboard > Impostazioni > Autenticazione**, e ogni amministratore principale che accede con una password o con un link inviato per email compie anche un secondo passaggio, compreso chi diventa amministratore principale in seguito. Attivarla disconnette gli amministratori principali che non ne hanno uno, tranne nella sessione che l'ha attivata, e ognuno di loro configura un'app di autenticazione o una chiave di sicurezza al prossimo accesso. Finché è attiva, nessun amministratore principale può disattivare la propria. Gli amministratori principali i cui account sono stati creati dal single sign-on sono esclusi: il loro provider di identità chiede il secondo fattore. Solo quando accedono con un link inviato per email compiono anche loro un secondo passaggio.
- **Account.** Crea e rimuovi gli account dal tuo provider di identità con [SCIM](/docs/identity/scim) (Enterprise Edition), così chi se ne va perde l'accesso quando il suo account viene rimosso.
- **Suggerimenti per gli inviti.** Mentre si digita un indirizzo da invitare, OneUptime suggerisce le persone del progetto, e propone ogni account del server solo agli amministratori principali. Lascia **Suggerisci ogni account di questo server** disattivato in **Admin Dashboard > Impostazioni > Autenticazione** se il server ospita più di un'organizzazione: se è attivo, mostra a chiunque possa invitare persone in un progetto il nome e l'email di ogni account del server.
- **Entrare senza invito.** Chi viene aggiunto a un team accetta prima un invito. Lascia **Aggiungi persone ai team senza invito** disattivato in **Admin Dashboard > Impostazioni > Autenticazione** se il server ospita più di un'organizzazione: se è attivo, chiunque possa aggiungere persone a un team può portare nel proprio progetto qualsiasi account del server senza chiedere al suo titolare. Vedi [Aggiungere persone senza invito](/docs/permissions/inviting-people#aggiungere-persone-senza-invito).
- **Sessioni.** Limita quanto dura un accesso, e per quanto tempo può restare inutilizzato, con [Durata della sessione](/docs/self-hosted/session-length) (Enterprise Edition).
- **Privilegio minimo.** Dai a ogni persona, team e chiave API solo le autorizzazioni di cui ha bisogno, e una data di scadenza a ogni chiave API. Vedi [Autorizzazioni](/docs/permissions/index).

### Far rientrare un amministratore principale

Un amministratore principale che ha perso il secondo passaggio o la password chiede a un altro amministratore principale di reimpostarli. L'unico rientra con un comando, eseguito dove gira OneUptime:

:::tabs
@tab Docker Compose
Dalla cartella in cui è stato installato OneUptime:

```bash
sh Scripts/Install/WithConfig.sh docker compose exec -T app oneuptime recover-admin you@example.com
```
@tab Kubernetes
```bash
kubectl exec deploy/<release>-app -n <namespace> -- oneuptime recover-admin you@example.com
```
:::

Il comando rimuove le app di autenticazione, le passkey, le chiavi di sicurezza e i codici di backup dell'account, termina le sue sessioni e mostra un link per scegliere una nuova password. Il link funziona una sola volta, entro un giorno, per chiunque lo abbia. Se prima veniva chiesto un secondo passaggio, viene chiesto ancora: l'account ne configura uno nuovo al prossimo accesso. Il comando funziona solo per gli amministratori principali, e resta nel [log di audit](/docs/configuration/audit-logs) (Enterprise Edition) dei loro progetti.

Sull'avvio rapido autonomo, esegui `docker compose -f compose.quickstart.yml exec -T app oneuptime recover-admin you@example.com`.

## Registrare ciò che accade

- Attiva i [Log di audit](/docs/configuration/audit-logs) (Enterprise Edition) in ogni progetto. Ogni voce registra chi ha agito, cosa ha fatto a quale risorsa, e la modifica; nessuno può modificare o eliminare una voce, che viene conservata da 7 a 180 giorni.
- Invia le voci al tuo SIEM, a un ricevitore syslog o a uno storage man mano che vengono registrate, per conservarle più a lungo: vedi [Esportazione del log di audit](/docs/configuration/audit-log-export).
- Il log di audit di Kubernetes, e i log del tuo load balancer e dei tuoi nodi, vengono dalla tua piattaforma.

## Tenere i segreti nel tuo archivio dei segreti

Dai al chart le password e le chiavi di cui ha bisogno come Secret Kubernetes che crei tu, tramite i valori `existingSecret` e `externalSecrets` del chart, invece che in `values.yaml`. [Segreti](/docs/self-hosted/secrets) li elenca tutti, con ciò che si rompe cambiandoli e come ruotarli. Ruota `encryptionSecret` solo con il Job di rotazione che quella pagina descrive: un nuovo valore da solo rende illeggibile ogni credenziale salvata. Conserva una copia di `ENCRYPTION_SECRET` con i tuoi backup: un backup ripristinato senza di essa legge come vuota ogni credenziale che contiene.

### Leggere i segreti dai file

Ognuna di queste impostazioni può invece venire da un file. Imposta `NAME_FILE` sul percorso del file, come `ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret`, e OneUptime legge `NAME` dal file, senza gli spazi e gli a capo che lo circondano:

- `ENCRYPTION_SECRET`, `ENCRYPTION_SECRET_PREVIOUS`, `ONEUPTIME_SECRET` e `REGISTER_PROBE_KEY`
- `CLICKHOUSE_PASSWORD`, e le password di Valkey: `VALKEY_PASSWORD` e `VALKEY_SENTINEL_PASSWORD`
- I segreti email del server: `GLOBAL_EMAIL_SMTP_PASSWORD`, `GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET`, `GLOBAL_EMAIL_SENDGRID_API_KEY`, `GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY`, `GLOBAL_EMAIL_MAILGUN_API_KEY`, `GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN` e `GLOBAL_EMAIL_RESEND_API_KEY`
- `GLOBAL_TWILIO_AUTH_TOKEN`, `VAPID_PRIVATE_KEY` e `LETS_ENCRYPT_ACCOUNT_KEY`
- `DATABASE_PASSWORD`, come prima

Quando sono impostati sia `NAME` sia `NAME_FILE`, vince il file. All'avvio, il log di OneUptime nomina ogni impostazione letta da un file, e segnala quando `NAME` conteneva un altro valore. Non scrive mai nel log ciò che contiene un file. Un file che non riesce a leggere, o uno vuoto, lo ferma, e il log nomina l'impostazione e il file.

### Docker Compose

`config.env` contiene ogni password e chiave di un'installazione Docker Compose, quindi dovrebbe poterlo leggere solo il suo proprietario:

- `npm start` e l'installer creano `config.env` leggibile e scrivibile solo dal suo proprietario (modalità `600`). Lo stesso fa `npm start` con un `config.env` che hai copiato tu da `config.example.env`, prima di scriverci i segreti.
- `npm start` e `npm run doctor` avvisano di un `config.env` più vecchio che altri utenti del server possono leggere o modificare. Rendilo privato con `npm run doctor -- --fix`, oppure con:

```bash
chmod 600 config.env
```

- Esegui `npm start`, `npm run update`, `npm run doctor` e `npm run backup` come l'utente proprietario di `config.env`, oppure come root. Un altro utente non può leggere un `config.env` privato: `npm start`, `npm run update` e `npm run doctor` si fermano, e dicono di chi è e cosa eseguire. Per passare l'installazione a un altro utente, dagli il file con `sudo chown <user> config.env`.
- Nessun container legge `config.env`: `npm start` passa le sue impostazioni a Docker Compose. Un `config.env` privato non cambia nulla per OneUptime stesso.

Per tenere del tutto un segreto fuori da `config.env`, dallo all'app come secret Docker. Per `ENCRYPTION_SECRET`:

:::steps
### Mettere la chiave in un file

Scrivi la chiave con cui gira OneUptime in un file che solo l'app può leggere. L'app gira con UID 1000. Mantieni la stessa chiave: una nuova non può leggere ciò che OneUptime ha cifrato.

```bash
sudo install -d -m 700 /etc/oneuptime
sh Scripts/Install/WithConfig.sh sh -c 'printf "%s\n" "$ENCRYPTION_SECRET"' | sudo tee /etc/oneuptime/encryption_secret > /dev/null
sudo chown 1000 /etc/oneuptime/encryption_secret
sudo chmod 400 /etc/oneuptime/encryption_secret
```

### Dare il file all'app

Crea `docker-compose.override.yml` accanto a `docker-compose.yml`, o aggiungi questo al tuo:

```yaml title="docker-compose.override.yml"
services:
  app:
    secrets:
      - encryption_secret
  ingress:
    secrets:
      - encryption_secret
    environment:
      ENCRYPTION_SECRET_FILE: /run/secrets/encryption_secret
secrets:
  encryption_secret:
    file: /etc/oneuptime/encryption_secret
```

L'ingress legge la chiave solo quando non può chiedere i suoi certificati all'app.

### Far puntare OneUptime al file

In `config.env`, svuota `ENCRYPTION_SECRET` e indica il file:

```ini title="config.env"
ENCRYPTION_SECRET=
ENCRYPTION_SECRET_FILE=/run/secrets/encryption_secret
```

### Riavviare OneUptime

```bash
npm start
```

L'app dice da dove ha letto la chiave:

```bash
sh Scripts/Install/WithConfig.sh docker compose logs app | grep ENCRYPTION_SECRET_FILE
```

Stampa `ENCRYPTION_SECRET is read from /run/secrets/encryption_secret, the file ENCRYPTION_SECRET_FILE names.`
:::

Conserva una copia della chiave con i tuoi backup: `npm run backup` salva il database, e un database ripristinato ha bisogno dello stesso `ENCRYPTION_SECRET`.

Per ruotare una chiave tenuta in un file senza rimettere la vecchia chiave in `config.env`, copia la vecchia chiave in un secondo file di segreti, montalo per l'app e, finché la rotazione è in corso, imposta `ENCRYPTION_SECRET_PREVIOUS_FILE` in `config.env` sul suo percorso.

`VAPID_PRIVATE_KEY`, `LETS_ENCRYPT_ACCOUNT_KEY`, `GLOBAL_TWILIO_AUTH_TOKEN` e i segreti `GLOBAL_EMAIL_` si spostano allo stesso modo, senza l'ingress: solo l'app li legge. Tieni `ONEUPTIME_SECRET`, `REGISTER_PROBE_KEY`, `CLICKHOUSE_PASSWORD` e `VALKEY_PASSWORD` in `config.env`: l'ingress, le sonde, e il ClickHouse e il Valkey eseguiti da Docker Compose li leggono anche da lì.

### Kubernetes

Il chart dà a ogni pod i suoi segreti dai Secret di Kubernetes. Per leggerli invece dal tuo archivio dei segreti, montali come file con il [Secrets Store CSI Driver](https://secrets-store-csi-driver.sigs.k8s.io/) e il suo provider per il tuo archivio: HashiCorp Vault, AWS Secrets Manager, Azure Key Vault o Google Secret Manager. Poi fai puntare `NAME_FILE` a ciascun file.

Crea nel namespace della release una `SecretProviderClass` chiamata `oneuptime-secrets` che metta la chiave in un file chiamato `encryption-secret`. Poi aggiungi a `values.yaml`:

```yaml title="values.yaml"
extraVolumes:
  - name: oneuptime-secrets
    csi:
      driver: secrets-store.csi.k8s.io
      readOnly: true
      volumeAttributes:
        secretProviderClass: oneuptime-secrets
extraVolumeMounts:
  - name: oneuptime-secrets
    mountPath: /mnt/secrets
    readOnly: true
extraEnv:
  - name: ENCRYPTION_SECRET_FILE
    value: /mnt/secrets/encryption-secret
```

I `extraVolumes`, `extraVolumeMounts` e `extraEnv` di primo livello raggiungono ogni servizio che legge questi segreti, così ciascuno legge la stessa chiave. Il chart imposta comunque `ENCRYPTION_SECRET` dal suo Secret: vince il file, e il log di ogni pod nomina il file all'avvio.

Per ruotare una chiave montata dal tuo archivio dei segreti senza copiare la vecchia chiave in un Secret Kubernetes, monta la vecchia chiave come secondo file (come `/mnt/secrets/encryption-secret-previous`) e imposta `encryptionSecretRotation.previousSecret.file` sul suo percorso. Il chart imposta `ENCRYPTION_SECRET_PREVIOUS_FILE` su ogni pod e sul Job di rotazione.

Con `ONEUPTIME_SECRET_FILE`, `helm test`, il CronJob del doctor e il report dei backup di CloudNativePG leggono la chiave del cluster dallo stesso file, quindi il chart monta anche nei loro pod il volume che lo contiene. I due CronJob girano con service account propri, `<release>-doctor` e `<release>-postgresql-cnpg-backup-report`: un archivio che ammette i service account per nome deve ammettere anche questi.

Metti nel tuo archivio la chiave con cui gira l'installazione. Una nuova chiave non può leggere ciò che OneUptime ha cifrato. Questo stampa la chiave che ha creato il chart:

```bash
kubectl get secret <release>-secrets -n <namespace> -o jsonpath='{.data.encryption-secret}' | base64 -d
```

Con HashiCorp Vault, usa il suo provider CSI. Il Vault Agent Injector ha bisogno di annotazioni su ogni pod, che il chart non ti permette di aggiungere. Le password dei database eseguiti dal chart restano nei Secret del chart: i database le leggono da lì.

## Proteggere i dati a riposo

OneUptime tiene la configurazione e le code dei job in PostgreSQL, la telemetria in ClickHouse, e la cache in Valkey. Cifra i volumi che usano con la tua piattaforma di storage. Fanne il backup, e prova i ripristini: la Enterprise Edition fa il backup di PostgreSQL e ClickHouse su uno storage compatibile con S3 che gestisci tu, come descrive [Backup](/docs/installation/backups).

Anche ClickHouse tiene dei propri record. Scrive ogni query che esegue in `system.query_log`, con i suoi valori compilati, e ai livelli di log `debug` e `trace` scrive le condizioni che pianifica nel suo log del server e in `system.text_log`. Le scansioni di sicurezza inviano le parole che cercano in modo che nessuno di questi record le contenga, a qualsiasi livello di log. Le letture che confrontano i valori di una persona li inviano allo stesso modo, e su un cluster restano anche fuori dalla query che ogni shard riceve e annota: un indirizzo che qualcuno cerca accanto al token dietro cui una regola di mascheramento lo nasconde, le email, gli indirizzi, gli URL e gli hash di un caso di sicurezza, i valori cercati nella threat intelligence, le voci di un elenco di controllo, gli indirizzi il cui traffico di rete viene letto, un nome di metrica che contiene un valore, e i pattern di un tipo di dati, compresi i tuoi. Se imposti ClickHouse sul suo analizzatore precedente (`enable_analyzer = 0`), le righe `trace` di alcune versioni, tra cui la 24.8, possono ancora mostrare un valore che una di queste letture cerca tramite un indice. Le altre letture inviano i loro valori così come sono, come il testo di una ricerca nei log o un indirizzo digitato in un filtro. Il ClickHouse di OneUptime scrive i log a livello `warning` e conserva i suoi log di sistema per un tempo limitato. Se esegui un tuo ClickHouse, fai lo stesso: imposta `<logger><level>warning</level></logger>`, e un TTL su `system.query_log` e `system.text_log`, come fanno i file in [Clickhouse/config.d](https://github.com/OneUptime/oneuptime/tree/main/Clickhouse/config.d).

## Applicare le patch

Verifica ogni release prima che venga eseguita, come mostra [Sicurezza della supply chain](/docs/self-hosted/supply-chain-security), e leggi le sue note in [Aggiornamento](/docs/installation/upgrading). OneUptime pubblica i suoi avvisi di sicurezza su GitHub; su una rete senza accesso a internet, il [controllo degli aggiornamenti](/docs/self-hosted/update-checks) può leggerli da un mirror e avvisare i tuoi amministratori principali quando uno riguarda la versione che esegui.

Il gateway di ingresso esegue nginx, che OneUptime integra nella sua immagine `nginx`, quindi le correzioni di sicurezza di nginx ti arrivano con le release di OneUptime. Per vedere quale nginx esegue il tuo gateway (su Docker Compose, dalla cartella in cui hai installato OneUptime):

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec ingress nginx -v
```
@tab Kubernetes
```bash
kubectl exec -n <namespace> deploy/<release>-nginx -- nginx -v
```
:::

### Disattiva HTTP/2 finché non puoi aggiornare

Il gateway parla HTTP/2 sulla porta HTTPS dell'indirizzo della tua installazione solo quando termina da sé TLS per quell'indirizzo, con un certificato Let's Encrypt (`PROVISION_SSL=true` su Docker Compose, `ssl.provision: true` su Kubernetes) o con il tuo (`SSL_CERTIFICATE_FILE`, `ssl.certificate.existingSecret`), e senza TLS sulla sua porta OTLP su gRPC, 4317. Quando un tuo load balancer o ingress termina TLS davanti a lui, il gateway parla solo HTTP/1.1 sulla porta HTTPS.

Quindi, quando nginx corregge una vulnerabilità in HTTP/2 e non puoi ancora aggiornare OneUptime, disattiva HTTP/2 su un gateway che termina TLS. La correzione è aggiornare, e questa impostazione chiude HTTP/2 finché non puoi farlo. Per esempio, nginx 1.30.7 ha corretto CVE-2026-123007 e CVE-2026-123633, che permettevano a chiunque possa raggiungere il gateway di mandare in crash i suoi processi worker, e forse di eseguirvi codice. Un gateway con un nginx più vecchio le ha entrambe, e viene da una release che non ha ancora questa impostazione: aggiornalo.

:::tabs
@tab Docker Compose
```bash title="config.env"
NGINX_HTTP2=off
```

Poi ricrea i container con il nuovo `config.env`:

```bash
npm run start
```
@tab Kubernetes
```yaml title="values.yaml"
nginx:
  http2: false
```

Poi applicalo:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

Il log del gateway dice allora `HTTP/2 is off`. Una richiesta che chiede HTTP/2 ottiene HTTP/1.1: questo stampa `1.1` mentre HTTP/2 è disattivato, e `2` mentre è attivo.

```bash
curl -s -o /dev/null -w '%{http_version}\n' --http2 https://oneuptime.example.com
```

- **Cosa smette di funzionare.** OTLP su gRPC verso l'indirizzo della tua installazione. gRPC ha bisogno di HTTP/2, quindi il gateway rifiuta la connessione di un exporter, e l'exporter segnala un errore TLS sul protocollo applicativo. OTLP su HTTP continua a funzionare, e i browser passano a HTTP/1.1.
- **Quanto dura.** Finché non lo reimposti: `NGINX_HTTP2=on`, o `nginx.http2: true` su Kubernetes. Riavvii e aggiornamenti lo mantengono, quindi reimpostalo una volta che il tuo gateway esegue un nginx corretto. Fino ad allora, `npm start` e `npm run doctor` su Docker Compose, e `helm install` e `helm upgrade` su Kubernetes, dicono che è disattivato.
- **Cosa non corregge.** Tutto ciò che è fuori da HTTP/2. nginx 1.30.7 ha corretto anche CVE-2026-118899, un denial of service su TLS 1.3 che raggiunge ogni listener HTTPS con un certificato, compresi quelli delle pagine di stato su domini propri. Solo l'aggiornamento corregge questo.

## Crittografia e FIPS 140

Le immagini di OneUptime non sono build validate FIPS 140. I suoi servizi sono compilati con le librerie crittografiche che usano, come OpenSSL e AWS-LC, e nessuna di queste è un modulo validato FIPS 140. PostgreSQL, ClickHouse e Valkey usano le proprie librerie crittografiche. Eseguire i tuoi nodi in modalità FIPS non cambia ciò che gira dentro i container.

Dove è richiesta una crittografia validata FIPS 140:

- Termina il TLS che arriva dall'esterno del cluster su un load balancer o un ingress controller che usa un modulo validato, e mantieni la rete interna del cluster entro il tuo perimetro.
- Cifra i volumi dei database con il modulo validato della tua piattaforma di storage.
- Parla dei tuoi requisiti con [OneUptime](mailto:sales@oneuptime.com).

### Crittografia post-quantistica (scambio di chiavi ibrido TLS 1.3)

Quando l'ingress nginx di OneUptime termina TLS (per le pagine di stato su domini personalizzati o per l'indirizzo della tua installazione con `PROVISION_SSL=true` / `SSL_CERTIFICATE_FILE`), usa `TLSv1.2 TLSv1.3` per impostazione predefinita e dà priorità ai gruppi ibridi post-quantistici ML-KEM rispetto al fallback ECDHE classico:

- **Gruppi ibridi predefiniti:** `X25519MLKEM768`, `SecP256r1MLKEM768` e `SecP384r1MLKEM1024` (NIST FIPS 203 ML-KEM combinato con X25519 / NIST P-256 / P-384 classico), con fallback automatico a `X25519`, `prime256v1`, `secp384r1` e `secp521r1` per i client che non annunciano gruppi ibridi.
- **TLS 1.3 rigoroso o gruppi personalizzati:** Imposta `NGINX_SSL_PROTOCOLS="TLSv1.3"` (`nginx.sslProtocols: "TLSv1.3"` in Helm) per disabilitare TLS 1.2, oppure sovrascrivi `NGINX_SSL_ECDH_CURVE` (`nginx.sslEcdhCurve` in Helm) per personalizzare l'elenco dei gruppi OpenSSL. I protocolli deprecati (`TLSv1`, `TLSv1.1`, `SSLv3`) non sono mai accettati. L'ingress offre solo i gruppi noti all'OpenSSL a cui è collegato il suo nginx, nel tuo ordine, e il suo log nomina quelli che ha tralasciato, come i gruppi ML-KEM prima di OpenSSL 3.5, o un nome scritto male: se non ne conosce nessuno, offre `auto`, la scelta di OpenSSL stesso.
- **Osservabilità e verifica:** Ogni riga HTTPS nel log di accesso dell'ingress registra `tls_proto`, `tls_cipher` e `tls_group` (`$ssl_curve`), consentendo di verificare quanto traffico negozia ML-KEM ibrido rispetto a ECDHE classico. Puoi anche testare un endpoint live con OpenSSL 3.5+:

```bash
openssl s_client -connect oneuptime.example.com:443 -tls1_3 -groups X25519MLKEM768 </dev/null 2>&1 | grep -E 'Protocol|Cipher|Negotiated TLS1\.3 group'
```

Ciò protegge l'accordo di chiavi TLS 1.3 dalla raccolta del traffico per decifratura futura. I certificati server X.509 restano classici (ECDSA/RSA) in attesa della standardizzazione delle firme post-quantistiche da parte di CA pubbliche e browser, e la nota FIPS 140 sopra riportata continua ad applicarsi.

## Checklist

| Requisito | Dove è soddisfatto |
| --- | --- |
| Container eseguiti senza root, senza escalation dei privilegi, con le capability rimosse | I valori predefiniti del chart Helm, e `platform.preset: restricted` per i database e il Runner globale |
| Nessuna connessione in uscita non necessaria | I valori air-gapped, e le tue policy di rete |
| Trasporto cifrato | TLS sul tuo load balancer o ingress |
| Accesso centralizzato, autenticazione a più fattori | SSO con **Richiedi l'SSO per l'accesso**, i fattori del tuo provider di identità |
| Ciclo di vita degli account | SCIM dal tuo provider di identità |
| Limiti di sessione | Durata della sessione |
| Traccia di audit a prova di manomissione, conservata centralmente | Log di audit ed Esportazione del log di audit |
| Software da una fonte nota | Firme delle immagini e del chart, SBOM, report delle vulnerabilità |
| Segreti tenuti fuori dai file leggibili | `config.env` leggibile solo dal suo proprietario; impostazioni `NAME_FILE` con secret Docker o un volume di secret CSI |
| Crittografia validata FIPS 140 | Il tuo load balancer, ingress e storage, come sopra |

## Passaggi successivi

:::cards
- [Mappatura dei controlli NIST SP 800-53](/docs/self-hosted/nist-800-53): Ogni famiglia di controlli, cosa copre OneUptime, cosa resta a tuo carico.
- [Sicurezza della supply chain](/docs/self-hosted/supply-chain-security): Verifica ogni immagine e il chart prima che vengano eseguiti.
- [Installazione air-gapped](/docs/installation/air-gapped): Porta una release in una rete senza internet.
:::
