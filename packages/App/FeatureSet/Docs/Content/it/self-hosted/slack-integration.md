# Integrazione Slack

Connetti il tuo OneUptime self-hosted a Slack. Crei un'app Slack dal manifest generato dal tuo server, dai a OneUptime le credenziali dell'app e connetti ogni progetto a un'area di lavoro. OneUptime pubblica poi incidenti, avvisi e manutenzioni programmate nei tuoi canali, e il tuo team agisce su di essi da Slack.

Questa pagina è per chi gestisce il server OneUptime. Una volta connesso Slack, le regole di notifica si configurano per progetto: vedi [Slack](/docs/workspace-connections/slack).

:::cards
- [Configurare l'app Slack](#configurare-lapp-slack): Crea l'app dal tuo manifest e connetti un progetto.
- [Variabili d'ambiente](#variabili-dambiente): I tre valori di cui OneUptime ha bisogno dall'app.
- [Accesso di rete](#accesso-di-rete-per-le-installazioni-self-hosted): I callback che Slack deve poter raggiungere.
- [Risoluzione dei problemi](#risoluzione-dei-problemi): Cosa significano i messaggi della pagina Slack e cosa fare.
:::

## Come funziona

L'app Slack è tua: è installata nella tua area di lavoro e parla solo con il tuo server. Il traffico scorre in entrambe le direzioni, e ogni direzione ha bisogno del proprio accesso di rete.

```mermaid title="Connettere un progetto a Slack e poi usarlo"
sequenceDiagram
    participant B as Il tuo browser
    participant O as OneUptime
    participant S as Slack
    B->>O: Connect with Slack
    O-->>B: Reindirizzamento a Slack
    B->>S: Consenti l'app
    S-->>B: Reindirizzamento<br/>a /api/slack/auth
    B->>O: Codice monouso
    O->>S: Scambia il codice<br/>con un token del bot
    Note over O,S: Una volta connesso
    O->>S: Pubblica messaggi,<br/>HTTPS in uscita
    S->>O: Eventi, clic, comandi,<br/>HTTPS in entrata
```

- **In uscita**: OneUptime chiama la Web API di Slack per pubblicare messaggi, creare canali e caricare immagini.
- **In entrata**: Slack chiama quattro route sul tuo server per eventi, clic sui pulsanti, menu e comandi slash. Ogni richiesta è firmata con il signing secret dell'app. OneUptime rifiuta una richiesta la cui firma non corrisponde o il cui timestamp ha più di cinque minuti.

## Prima di iniziare

- Un'area di lavoro Slack in cui puoi creare e installare app.
- Un nome host HTTPS pubblico per OneUptime che Slack possa raggiungere. Vedi [Accesso di rete](#accesso-di-rete-per-le-installazioni-self-hosted).
- Accesso alla configurazione del server: `config.env` per Docker Compose, o i tuoi values di Helm per Kubernetes.
- Per connettere un progetto, il ruolo **Proprietario del progetto**, **Amministratore del progetto** o **Membro del progetto** in quel progetto.

## Configurare l'app Slack

:::steps
### Imposta l'URL pubblico

OneUptime costruisce il manifest dell'app e ogni URL di callback da `HOST` e `HTTP_PROTOCOL`. Impostali sul nome host che Slack chiamerà, in HTTPS:

:::tabs
@tab Docker Compose
```bash title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
```
@tab Kubernetes
```yaml title="values.yaml"
host: oneuptime.example.com
httpProtocol: https
```
:::

Questi valori generano solo URL. Non creano record DNS, certificati né regole del firewall.

### Copia il manifest dell'app

Apri **Impostazioni del progetto > Area di lavoro > Slack**. Finché Slack non è configurato sul server, la pagina mostra **Integrare Slack con il tuo progetto OneUptime** con il manifest generato per il tuo nome host. È servito anche su `https://oneuptime.example.com/api/slack/app-manifest`.

Controlla che ogni URL del manifest inizi con il tuo nome host pubblico. Se non è così, correggi prima `HOST` e `HTTP_PROTOCOL` e applica la modifica.

### Crea l'app Slack

Su [api.slack.com/apps](https://api.slack.com/apps), crea una nuova app da un manifest, scegli la tua area di lavoro e incolla il manifest. Usa sempre il manifest generato dal tuo server, così che i suoi URL corrispondano al tuo nome host.

### Copia le credenziali dell'app

Nella pagina **Basic Information** dell'app, sotto **App Credentials**, copia **Client ID**, **Client Secret** e **Signing Secret**.

### Aggiungi le credenziali a OneUptime

:::tabs
@tab Docker Compose
```bash title="config.env"
SLACK_APP_CLIENT_ID=YOUR_SLACK_APP_CLIENT_ID
SLACK_APP_CLIENT_SECRET=YOUR_SLACK_APP_CLIENT_SECRET
SLACK_APP_SIGNING_SECRET=YOUR_SLACK_APP_SIGNING_SECRET
```
@tab Kubernetes
```yaml title="values.yaml"
slackApp:
  clientId: "YOUR_SLACK_APP_CLIENT_ID"
  clientSecret: "YOUR_SLACK_APP_CLIENT_SECRET"
  signingSecret: "YOUR_SLACK_APP_SIGNING_SECRET"
```

Per tenere i valori in un Secret di Kubernetes gestito da te, imposta invece `slackApp.existingSecret`: il suo `name` e le chiavi `clientIdKey`, `clientSecretKey` e `signingSecretKey`.
:::

### Applica la configurazione

:::tabs
@tab Docker Compose
```bash
npm run start
```

Questo ricrea i container con il nuovo `config.env`. `docker compose restart` non lo rilegge.
@tab Kubernetes
```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

Quando OneUptime è di nuovo attivo, **Impostazioni del progetto > Area di lavoro > Slack** mostra un pulsante **Connetti con Slack** al posto del manifest.

### Verifica l'URL di richiesta degli eventi

Nelle **Event Subscriptions** dell'app Slack, verifica l'URL di richiesta. OneUptime risponde alla challenge di Slack solo dopo che il signing secret è impostato, quindi riprova se la verifica non è riuscita mentre creavi l'app.

### Connetti il progetto

In **Impostazioni del progetto > Area di lavoro > Slack**, seleziona **Connetti con Slack** e consenti l'app in Slack. Slack ti riporta alla stessa pagina, che ora mostra il nome della tua area di lavoro.

### Connetti il tuo account Slack

Pulsanti, moduli e comandi agiscono come l'utente OneUptime collegato all'account Slack che li usa. Ogni persona apre **Impostazioni utente > Area di lavoro > Slack** e seleziona **Connect my account with Slack**. Chi non ha connesso un account riceve, dove ha premuto, una risposta con un pulsante **Connect Slack account**, che lo collega in un solo passaggio.
:::

## Variabili d'ambiente

| Docker Compose (`config.env`) | Helm (`values.yaml`) | Obbligatoria | Valore |
| --- | --- | --- | --- |
| `SLACK_APP_CLIENT_ID` | `slackApp.clientId` | Sì | Il **Client ID** dell'app. Senza di esso, la pagina Slack mostra la guida alla configurazione invece di **Connetti con Slack**. |
| `SLACK_APP_CLIENT_SECRET` | `slackApp.clientSecret` | Sì | Il **Client Secret** dell'app, usato per scambiare con un token il codice restituito da Slack. |
| `SLACK_APP_SIGNING_SECRET` | `slackApp.signingSecret` | Sì | Il **Signing Secret** dell'app. Ogni richiesta di Slack viene verificata con esso. |
| `HOST` | `host` | Sì | Il tuo nome host pubblico, senza lo schema. |
| `HTTP_PROTOCOL` | `httpProtocol` | Sì | `https`. Slack chiama solo URL HTTPS. |

## Cosa può fare l'app

Il manifest configura queste funzionalità. Ognuna raggiunge il tuo server sulla route indicata, quindi funziona solo quando Slack può raggiungere quella route.

| Funzionalità | Cosa fa | Route |
| --- | --- | --- |
| `/oneuptime` | Dichiarare un incidente, programmare una manutenzione, vedere chi è reperibile, chiamare qualcuno e chiedere a OneUptime AI; `/oneuptime help` elenca tutti i comandi | `POST /api/slack/command` |
| Le scorciatoie **Create New Incident** e **Create Scheduled Event** | Dichiarare un incidente o programmare una manutenzione dalle scorciatoie di Slack | `POST /api/slack/interactive` |
| Pulsanti e moduli nei messaggi di OneUptime | Prendere in carico, risolvere, aggiungere una nota, cambiare lo stato, eseguire una policy di reperibilità | `POST /api/slack/interactive` e `POST /api/slack/options-load` |
| Eventi | Menzioni, messaggi, reazioni e pin, per esempio per salvare un messaggio come nota | `POST /api/slack/events` |
| La scheda **Home** dell'app | I tuoi turni di reperibilità e gli incidenti e gli avvisi aperti, con pulsanti per dichiarare un incidente, programmare una manutenzione, chiamare qualcuno e vedere chi è reperibile | `POST /api/slack/events` e `POST /api/slack/interactive` |
| Un saluto in ogni canale a cui viene aggiunta l'app | Come fare una domanda a OneUptime AI e dove aggiungere una regola di notifica | `POST /api/slack/events` |
| Sapere che l'app è stata disinstallata | La scheda Slack del progetto dice subito **Non funziona**, e i Proprietari del progetto e gli Amministratori del progetto ricevono un'email | `POST /api/slack/events` |

### Immagini nei messaggi

Le descrizioni di incidenti e avvisi possono contenere screenshot, per esempio quello di un monitor sintetico (vedi [Mostrare uno screenshot](/docs/monitor/incident-alert-templating#mostrare-uno-screenshot)). OneUptime li mostra nei messaggi Slack caricando ciascuno nella tua area di lavoro come file privato, il che richiede lo scope del bot `files:write`. Il manifest generato lo include.

Se hai creato la tua app Slack da un manifest più vecchio, aggiungi `files:write` in **OAuth & Permissions > Bot Token Scopes** (o aggiorna l'app dal manifest attuale). Poi seleziona di nuovo **Connetti con Slack** in **Impostazioni del progetto > Area di lavoro > Slack**, perché il nuovo scope venga concesso. Fino ad allora, ogni screenshot viene mostrato come il suo testo alternativo.

### Gruppi di utenti di reperibilità

Mantenere il gruppo di utenti Slack di una pianificazione uguale a chi è reperibile (vedi [Gruppi di utenti di reperibilità](/docs/workspace-connections/slack#gruppi-di-utenti-di-reperibilità)) richiede gli scope del bot `usergroups:read` e `usergroups:write`. Il manifest generato li include.

Se hai creato la tua app Slack da un manifest più vecchio, aggiungi `usergroups:read` e `usergroups:write` in **OAuth & Permissions > Bot Token Scopes** (o aggiorna l'app dal manifest attuale). Poi seleziona di nuovo **Connetti con Slack** in **Impostazioni del progetto > Area di lavoro > Slack**, perché i nuovi scope vengano concessi. Fino ad allora, la scheda della pianificazione dice che l'app Slack di OneUptime non ha ancora il permesso di modificare i gruppi di utenti.

### App create da un manifest più vecchio

Un'app Slack creata da un manifest OneUptime precedente registra `/incident` e `/maintenance` come comandi propri, che possono entrare in conflitto con i comandi con lo stesso nome di altre app. Continuano a funzionare e aprono gli stessi moduli di `/oneuptime incident` e `/oneuptime maintenance`. Per sostituirli con `/oneuptime`, aggiorna l'app dal manifest che genera il tuo server: su [api.slack.com/apps](https://api.slack.com/apps), apri la pagina **App Manifest** dell'app, incolla il manifest e salva.

Un'app creata prima di `/oneuptime page` ha bisogno dello stesso aggiornamento: finché non lo ha, `/oneuptime page` non riesce a riconoscere chi menzioni con @, e apre un modulo per sceglierli invece di chiamarli subito. Poi seleziona di nuovo **Connetti con Slack** in **Impostazioni del progetto > Area di lavoro > Slack**, perché venga concesso lo scope `users:read.email` che il manifest aggiunge: con esso, una persona il cui account Slack non è collegato a OneUptime viene trovata dal suo indirizzo email.

Un'app creata prima della scheda **Home** richiede lo stesso aggiornamento: finché non lo ha, Slack non mostra nessuna scheda **Home** per l'app, e l'app non pubblica nessun saluto in un canale a cui viene aggiunta. L'aggiornamento attiva la scheda e iscrive l'app agli eventi `app_home_opened` e `member_joined_channel`. Non aggiunge nessuno scope, quindi non c'è niente da ricollegare.

Un'app installata per un'intera organizzazione su Slack Enterprise Grid richiede lo stesso aggiornamento per sapere quando un amministratore aggiunge OneUptime a uno dei workspace dell'organizzazione o lo rimuove. L'aggiornamento iscrive l'app agli eventi `team_access_granted` e `team_access_revoked`, e OneUptime rilegge allora subito i workspace. Fino ad allora, li rilegge quando servono e sono stati letti l'ultima volta più di 10 minuti prima, o quando qualcuno fa clic su **Aggiorna** nella scheda **Spazi di lavoro Slack**. Non aggiunge nessuno scope, quindi non c'è niente da ricollegare.

Un'app creata prima che OneUptime venisse a sapere della propria disinstallazione richiede lo stesso aggiornamento per dirlo subito. L'aggiornamento iscrive l'app agli eventi `app_uninstalled` e `tokens_revoked`: quando l'app viene disinstallata da un workspace, o il token del suo bot viene revocato, la scheda Slack di ogni progetto collegato dice **Non funziona**, e i Proprietari del progetto e gli Amministratori del progetto ricevono un'email. Fino ad allora, OneUptime se ne accorge al primo messaggio che Slack rifiuta. Non aggiunge nessuno scope, quindi non c'è niente da ricollegare.

## Accesso di rete per le installazioni self-hosted

### Direzione del traffico ed endpoint

| Traffico | Accesso necessario |
| --- | --- |
| Da OneUptime a Slack | DNS e HTTPS in uscita su TCP 443 verso `slack.com` per le chiamate alla Web API e lo scambio del token OAuth; `hooks.slack.com` per gli URL di risposta dei comandi e le notifiche tramite incoming webhook, quando usati |
| Da Slack a OneUptime | HTTPS pubblico su TCP 443 verso le quattro route POST qui sotto, per l'integrazione completa |
| Dal browser dell'utente a OneUptime | Accesso alla dashboard e reindirizzamenti OAuth verso `/api/slack/auth/:projectId/:userId` e `/api/slack/auth/:projectId/:userId/user`; possono restare accessibili tramite la VPN dell'utente |

I domini in uscita descrivono l'integrazione Slack di OneUptime, non una allowlist esaustiva per i client Slack o per ogni funzionalità di Slack. Un *incoming webhook* di Slack è ospitato da Slack: OneUptime gli invia messaggi, quindi non è un endpoint in entrata sul tuo server. Vedi la [guida agli incoming webhook](https://docs.slack.dev/messaging/sending-messages-using-incoming-webhooks/) di Slack.

Inoltra questi callback a OneUptime tramite il suo ingress:

| Metodo e percorso | Scopo |
| --- | --- |
| `POST /api/slack/events` | Verifica della Events API, reazioni, pin, menzioni e messaggi |
| `POST /api/slack/interactive` | Pulsanti, scorciatoie, invii di modali, e `/incident` e `/maintenance` di un'app più vecchia |
| `POST /api/slack/options-load` | Richieste di opzioni dei menu interattivi |
| `POST /api/slack/command` | Comando `/oneuptime` |

OAuth è un [reindirizzamento del browser seguito da uno scambio del token lato server](https://docs.slack.dev/authentication/installing-with-oauth/). Il manifest registra `/api/slack/auth` come prefisso dell'URL di reindirizzamento, e OneUptime aggiunge i percorsi del progetto e dell'utente quando avvia l'autorizzazione. Il solo accesso dal browser non permette a Slack di consegnare eventi o clic sui pulsanti.

### Installazioni private e sicurezza dei callback

```mermaid title="Pubblicare i callback di Slack da un'installazione privata"
flowchart TB
    Slack["Slack"] -->|HTTPS 443| GW["Gateway pubblico"]
    GW -->|"/api/slack/* solo POST"| ING["Ingress di OneUptime"]
    Users["Dipendenti in VPN"] --> ING
    ING --> App["App OneUptime"]
```

Usa un DNS pubblico e un gateway con un certificato HTTPS attendibile pubblicamente, una catena di certificati completa e una route privata verso il tuo ingress di OneUptime. Consenti il TCP 443 in entrata verso il gateway e inoltra solo le quattro route di callback qui sopra. Un `ClusterIP` privato, un nome DNS interno o la connessione VPN di un dipendente non sono raggiungibili da Slack. Con il DNS split, la dashboard e le route OAuth possono restare private sotto lo stesso nome host.

Rigenera il manifest e aggiorna l'app Slack dopo un cambio di nome host.

Attraverso il gateway, conserva:

- il metodo, il percorso, la query string e il body originale;
- `Content-Type`, `X-Slack-Signature` e `X-Slack-Request-Timestamp`;
- l'host pubblico e lo schema HTTPS, tramite header di proxy attendibili.

Escludi le route di callback dal SSO del browser, dai CAPTCHA e dalle pagine di accesso del proxy, e mantieni i controlli di OneUptime sul signing secret e sul timestamp. Tieni sincronizzato l'orologio del server: una richiesta sfasata di più di cinque minuti viene rifiutata. Slack documenta la [verifica della firma delle richieste](https://docs.slack.dev/authentication/verifying-requests-from-slack/); un controllo dell'IP di origine non la sostituisce.

### Verificare l'accesso e capire i limiti

:::steps
1. Nelle **Event Subscriptions** dell'app Slack, verifica l'URL di richiesta. Slack invia una [challenge POST e controlla il TLS](https://docs.slack.dev/apis/events-api/using-http-request-urls/).
2. Invia una notifica di prova, esegui un comando slash, premi un pulsante in un messaggio di incidente e attiva un evento sottoscritto.
3. Controlla i log del gateway e di OneUptime per le consegne non riuscite, senza registrare segreti.
:::

Slack si aspetta conferme rapide, tra cui [una risposta entro tre secondi per le interazioni](https://docs.slack.dev/interactivity/handling-user-interaction/). Un GET dal browser o un messaggio in uscita riuscito non verificano questi callback POST.

> [!WARNING]
> Se ogni connessione in entrata è vietata, un'app già autorizzata può ancora inviare messaggi tramite HTTPS in uscita, ma eventi, pulsanti, scorciatoie e comandi non possono funzionare. Il manifest di OneUptime usa callback HTTP e disattiva il Socket Mode; attivare il Socket Mode di Slack non è un sostituto supportato di queste route.

Le [impostazioni di accesso alla rete privata](/docs/self-hosted/private-network-access) controllano le richieste in uscita verso destinazioni private. Non espongono i callback a Slack.

## Risoluzione dei problemi

### La connessione non è stata completata

Quando Slack ti rimanda indietro e la connessione non è stata fatta, la pagina Slack da cui sei partito (**Impostazioni del progetto > Area di lavoro > Slack**, o le tue **Impostazioni utente > Area di lavoro > Slack** se stavi connettendo il tuo account) mostra **Slack non è stato connesso**, con una frase nella tua lingua che spiega il motivo. Il resto della pagina si carica come sempre, quindi puoi riconnetterti lì stesso. Non mostra mai cosa ha risposto Slack: quello è nel log del server OneUptime, con il motivo.

| La pagina dice | Cosa fare |
| --- | --- |
| **"Questo link di connessione non è valido, è scaduto o è già stato usato. Ricomincia."** | Il link funziona una volta, per 15 minuti, nel browser che l'ha avviato. Ricomincia dalla pagina Slack e completa in Slack entro 15 minuti, nello stesso browser. |
| **"Non hai l'autorizzazione per connettere questo progetto a Slack."** | Installare OneUptime in Slack richiede **Proprietario del progetto**, **Amministratore del progetto** o **Membro del progetto**. Viene verificato di nuovo quando Slack ti rimanda indietro, quindi un ruolo tolto nel frattempo chiude la connessione anche qui. |
| **"Non sei più membro di questo progetto."** | Per connettere il tuo account Slack devi essere membro del progetto quando Slack ti rimanda indietro. |
| **"Questo progetto non è ancora connesso a nessuno spazio di lavoro Slack."** | Installa prima OneUptime in Slack da **Impostazioni del progetto > Area di lavoro > Slack**, poi connetti il tuo account. |
| **"Hai effettuato l'accesso a uno spazio di lavoro Slack diverso da quello a cui è connesso questo progetto."** | Connetti il tuo account mentre hai effettuato l'accesso all'area di lavoro Slack in cui è installato il progetto. |
| **"Hai effettuato l'accesso a Slack come una persona diversa da quella che ha premuto il pulsante di collegamento in Slack, quindi non è stato collegato nulla."** | Un pulsante **Connect Slack account** funziona solo per l'account Slack che lo ha premuto. Accedi a Slack con il tuo account, oppure chiedi alla persona che lo ha premuto di premerlo. |
| **"La connessione è stata annullata, quindi non è stato modificato nulla."** | La richiesta non è stata consentita in Slack. Ricomincia e consentila. |
| **"Slack non è configurato su questo server OneUptime."** | Imposta `SLACK_APP_CLIENT_ID` e `SLACK_APP_CLIENT_SECRET` (vedi [Variabili d'ambiente](#variabili-dambiente)) e riavvia OneUptime. |
| **"OneUptime non è riuscito a completare la connessione. Riprova."** | Slack ha risposto con un errore, oppure una richiesta o una scrittura non è riuscita durante il completamento. Il log del server OneUptime dice quale. Riprova; se continua a succedere, controlla il log e le impostazioni dell'app Slack. |

### Quando Integrità di OneUptime dice che l'app Slack non funziona

Le impostazioni dell'app Slack sono quelle del server, quindi quando smettono di funzionare, Slack smette di funzionare in tutti i progetti insieme. OneUptime le controlla mentre Slack viene usato, e **Integrità di OneUptime** e **Configurazione del server** nell'Admin Dashboard dicono cosa non va, con la correzione. `npm run doctor` stampa la stessa rilevazione.

| Integrità di OneUptime dice | Cosa fare |
| --- | --- |
| OneUptime rifiuta le richieste di Slack: la loro firma non corrisponde a `SLACK_APP_SIGNING_SECRET` | Le richieste di Slack vengono rifiutate da 10 minuti o più, e da allora nessuna è stata accettata, quindi pulsanti, comandi slash ed eventi non fanno nulla. Copia di nuovo il **Signing Secret** dalla pagina **Basic Information** dell'app, imposta `SLACK_APP_SIGNING_SECRET` e [applica la configurazione](#applica-la-configurazione). La rilevazione scompare alla prossima richiesta di Slack che corrisponde. |
| Slack rifiuta il client ID o il secret dell'app Slack | Slack ha risposto a un collegamento con `invalid_client_id` o `bad_client_secret`, quindi nessun progetto può collegare Slack e nessuno può accedere con esso. Copia di nuovo il **Client ID** e il **Client Secret** (quello nuovo, se lo hai rigenerato), imposta `SLACK_APP_CLIENT_ID` e `SLACK_APP_CLIENT_SECRET` e applica la configurazione. La rilevazione scompare al prossimo collegamento che va a buon fine. |
| L'app Slack è configurata solo in parte | Alcune delle tre impostazioni sono impostate e altre no. Impostale tutte e tre, come in [Variabili d'ambiente](#variabili-dambiente). |

Finché Slack non invia al server una richiesta, come la pressione di un pulsante, Configurazione del server dice che l'app non è ancora controllata, e modificarne le impostazioni fa ripartire il controllo. Una richiesta con una firma mancante, malformata o scaduta viene rifiutata come prima e non viene mai contata. Una richiesta la cui firma non corrisponde viene contata solo se è destinata a un workspace o a un'organizzazione Slack a cui è collegato un progetto di questo server: chiunque può inviare al server una richiesta così.

### Altri problemi

:::details Slack non riesce a verificare l'URL di richiesta degli eventi
OneUptime risponde alla challenge di Slack solo quando `SLACK_APP_SIGNING_SECRET` è impostato e la richiesta lo raggiunge. Imposta il signing secret, applica la configurazione e riprova la verifica. Se non riesce ancora, controlla che `POST /api/slack/events` sia raggiungibile da Internet con un certificato attendibile pubblicamente.
:::

:::details Pulsanti e comandi slash non fanno nulla, ma le notifiche arrivano
Le notifiche sono in uscita, quindi funzionano senza accesso in entrata. Pulsanti, scorciatoie e comandi sono in entrata: controlla che Slack possa raggiungere `POST /api/slack/interactive` e `POST /api/slack/command`, e che il gateway conservi il body e gli header `X-Slack-Signature` e `X-Slack-Request-Timestamp`.
:::

:::details L'app dice che il mio account Slack non è connesso a OneUptime
Pulsanti, moduli e comandi richiedono che il tuo account Slack sia collegato al tuo utente OneUptime. Premi **Connect Slack account** nella risposta dell'app, oppure apri **Impostazioni utente > Area di lavoro > Slack** e seleziona **Connect my account with Slack**. Se sei stato rimosso dal progetto, l'app te lo dice invece, e le azioni da Slack vengono rifiutate.
:::

:::details Gli screenshot appaiono come testo
All'app Slack manca lo scope `files:write`. Vedi [Immagini nei messaggi](#immagini-nei-messaggi).
:::

## Passi successivi

:::cards
- [Slack](/docs/workspace-connections/slack): Crea regole di notifica e riepiloghi per il progetto.
- [Integrazione Microsoft Teams](/docs/self-hosted/microsoft-teams-integration): Configura anche il bot di Teams sul tuo server.
- [Accesso alla rete privata](/docs/self-hosted/private-network-access): Permetti a flussi di lavoro e webhook di raggiungere gli strumenti interni.
:::
