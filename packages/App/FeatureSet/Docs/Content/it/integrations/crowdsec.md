# CrowdSec

Ricevi gli avvisi di [CrowdSec](https://www.crowdsec.net/) negli eventi di sicurezza di OneUptime man mano che CrowdSec li genera, blocca con CrowdSec gli indirizzi nella blocklist del tuo progetto, e confronta i tuoi eventi con gli indirizzi che CrowdSec banna. Il plugin di notifica di CrowdSec stesso invia ogni avviso a una connessione CrowdSec, che apre casi dai rilevamenti di CrowdSec. Una volta attivato il blocco, OneUptime banna ogni indirizzo e ogni rete che blocchi tramite la Local API di CrowdSec, sottopone a verifica con un captcha dove i tuoi bouncer possono mostrarne uno, e ogni bouncer che legge la Local API lo applica. Quando CrowdSec stesso banna uno dei tuoi indirizzi, OneUptime lo segnala subito. Un feed di threat intel legge le decisioni di CrowdSec come fa un bouncer, così anche un accesso o una sessione VPN da un indirizzo che CrowdSec ha bannato altrove trova una corrispondenza.

:::cards
- [Configurare la connessione](#configurare-la-connessione): Una connessione, e la notifica che le invia gli avvisi di CrowdSec.
- [Cosa viene ricevuto](#cosa-viene-ricevuto): Come ogni avviso di CrowdSec diventa un evento di sicurezza.
- [Bloccare indirizzi con CrowdSec](#bloccare-indirizzi-con-crowdsec): Banna in CrowdSec gli indirizzi e le reti della tua blocklist, o sottoponili a verifica con un captcha.
- [La tua CA, e le macchine con un certificato](#una-local-api-dietro-la-tua-ca): Raggiungi una Local API firmata dalla tua CA, e accedi con un certificato TLS.
- [Quando CrowdSec banna un tuo indirizzo](#quando-crowdsec-banna-uno-dei-tuoi-indirizzi): Il caso che apre, e la correzione.
- [Leggere le decisioni di CrowdSec](#leggere-le-decisioni-di-crowdsec): Gli indirizzi che CrowdSec banna, inclusa la sua blocklist della community, come feed di threat intel.
- [Leggere le blocklist di CrowdSec](#leggere-le-blocklist-di-crowdsec): Le liste che la CrowdSec Console fornisce, come feed di threat intel.
- [Risoluzione dei problemi](#risoluzione-dei-problemi): Cosa significa ogni errore e cosa cambiare.
:::

## Come funziona

```mermaid title="Da un avviso di CrowdSec a un evento di sicurezza"
flowchart TB
    crowdsec["CrowdSec genera<br/>un avviso"] --> profile["Un profilo lo invia<br/>alla notifica<br/>oneuptime"]
    profile --> post["Il plugin http<br/>lo pubblica sulla<br/>connessione"]
    post --> event["Viene salvato come<br/>Detection Finding"]
```

La Local API di CrowdSec consegna ogni avviso che un profilo invia a una notifica al plugin di quella notifica. La notifica della connessione usa il plugin `http` di CrowdSec: pubblica l'avviso, nel JSON di CrowdSec stesso, sull'ingestione degli eventi di sicurezza con la tua chiave di acquisizione, nominando la connessione. OneUptime lo salva come un evento [OCSF](https://schema.ocsf.io/) Detection Finding (classe `2004`), lo confronta con le tue regole di rilevamento e apre un caso da ciascuno dei rilevamenti di CrowdSec stesso che raggiunge il livello di **Apri casi da** della connessione. Nulla viene interrogato: un avviso arriva pochi secondi dopo che CrowdSec lo ha generato.

## Prima di iniziare

- In OneUptime, il ruolo Proprietario del progetto, Amministratore del progetto o Amministratore della sicurezza. I ruoli Membro della sicurezza e Visualizzatore della sicurezza vedono le connessioni, ma non possono modificarle.
- CrowdSec 1.5 o successivo, con la sua Local API e il plugin di notifica `http` che include. Questa pagina è scritta su CrowdSec v1.8.2.
- HTTPS in uscita dall'host che esegue la Local API di CrowdSec verso il tuo OneUptime.
- Per bloccare anche gli indirizzi: una Local API che OneUptime possa raggiungere, e una macchina per OneUptime, con una password o un certificato client TLS (vedi [Bloccare indirizzi con CrowdSec](#bloccare-indirizzi-con-crowdsec)).
- Per leggere le decisioni di CrowdSec: una Local API che OneUptime possa raggiungere, e un bouncer per OneUptime (vedi [Leggere le decisioni di CrowdSec](#leggere-le-decisioni-di-crowdsec)).

## Configurare la connessione

:::steps
### Aggiungere la connessione in OneUptime

Apri **Prodotti → Eventi di sicurezza → Connessioni** (`/dashboard/{projectId}/security-events/connections`), fai clic su **Aggiungi connessione**, scegli **CrowdSec** e fai clic su **Avanti**. Per ricevere solo gli avvisi, lascia vuote tutte le impostazioni della tabella qui sotto; per bloccare anche gli indirizzi, compilale.

### Provarla prima di salvare

Fai clic su **Prova queste impostazioni** in **Testa prima di salvare**. Senza una Local API impostata, il test lo dice e non contatta nulla; con una, raggiunge la Local API e accede come la macchina, e non salva nulla. Poi fai clic su **Avanti**, dai alla connessione un **Nome** nel passaggio **Avvisi**, scegli il valore di **Apri casi da** e creala.

### Salvare la notifica sull'host di CrowdSec

Creare la connessione apre il suo **Invia avvisi**, che riapri poi dalla riga della connessione. In **Scegli una chiave di acquisizione** scegli una chiave, poi salva la notifica che mostra, con la tua chiave e la tua connessione già inserite, sull'host che esegue la Local API di CrowdSec:

```yaml title="/etc/crowdsec/notifications/oneuptime.yaml"
type: http
name: oneuptime

# info or quieter: at debug, CrowdSec logs each request's headers.
log_level: info

format: |
  {{.|toJson}}

url: https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=crowdsec
method: POST
headers:
  Content-Type: application/json
  x-oneuptime-token: YOUR_INGESTION_TOKEN
```

### Inviare gli avvisi dei tuoi profili a questa notifica

In `/etc/crowdsec/profiles.yaml`, aggiungi `oneuptime` alle `notifications` di ogni profilo i cui avvisi OneUptime deve ricevere, poi ricarica CrowdSec:

```yaml title="/etc/crowdsec/profiles.yaml"
notifications:
  - oneuptime
```

```bash
sudo systemctl reload crowdsec
```

### Inviare un avviso di test

```bash
sudo cscli notifications test oneuptime
```

**Invia avvisi** dice quando arriva, e **Visualizza avvisi** lo apre negli eventi di sicurezza. È un evento di gravità Informational, e non apre alcun caso.
:::

| Impostazione | Cosa inserire |
| --- | --- |
| **URL della Local API** | Solo per bloccare gli indirizzi: dove OneUptime raggiunge la Local API di CrowdSec, ad esempio `https://crowdsec.example.com:8080`. Usa `https` ovunque la connessione attraversi una rete. |
| **ID macchina** | Solo per bloccare gli indirizzi: la macchina con cui OneUptime accede con una password, aggiunta sull'host di CrowdSec con `sudo cscli machines add oneuptime --auto -f -`. Una macchina che accede con un certificato non ne ha bisogno. |
| **Blocca indirizzi con CrowdSec** | Disattivato su una nuova connessione. Attivato, banna in CrowdSec gli indirizzi, gli intervalli e le reti della tua blocklist, e richiede l'URL della Local API e una macchina (vedi [Bloccare indirizzi con CrowdSec](#bloccare-indirizzi-con-crowdsec)). |
| **Verifica con captcha** | Disattivato su una nuova connessione. Attivato, una verifica è una decisione captcha in CrowdSec. Attivalo solo quando i tuoi bouncer possono mostrare un captcha: un bouncer per firewall non può, e lascia passare l'indirizzo (vedi [Verifica con captcha](#verifica-con-captcha)). |
| **Password della macchina** | Solo per bloccare gli indirizzi: la password che `cscli` ha mostrato per la macchina. Lasciala vuota per una macchina che accede con un certificato. È cifrata, mai restituita dall'API e mai più mostrata. Sostituiscila con **Aggiorna le credenziali** sulla connessione. |
| **Certificato della CA** | In **Altri campi**, facoltativo: il certificato della tua CA, in PEM, quando ha firmato il certificato della Local API. OneUptime verifica allora il certificato della Local API rispetto a esso (vedi [Una Local API dietro la tua CA](#una-local-api-dietro-la-tua-ca)). |
| **Certificato client** | In **Altri campi**, facoltativo: per una macchina che accede con un certificato TLS invece che con una password, il suo certificato in PEM. |
| **Chiave client** | In **Altri campi**, con il certificato client: la sua chiave privata in PEM, senza passphrase. Cifrata come la password. |

Il passaggio **Avvisi** ha anche una **Descrizione** facoltativa, e **Abilitato**, che parte attivo. Una connessione non abilitata conserva come eventi gli avvisi che riceve, e non apre alcun caso da essi.

In un container, la notifica va nella cartella montata su `/etc/crowdsec/notifications/`, e un riavvio del container la legge. Un'installazione Kubernetes la dichiara nei suoi valori Helm sotto `config.notifications`, con `profiles.yaml` accanto sotto `config`.

## Cosa viene ricevuto

Ogni avviso che CrowdSec invia diventa un evento Detection Finding (classe OCSF `2004`), con fornitore e prodotto `CrowdSec`:

| Campo di CrowdSec | Colonna di OneUptime |
| --- | --- |
| `uuid`, o un hash per un avviso che non lo ha | UID dell'evento, che serve anche a scartare i duplicati |
| `stop_at`, o `start_at` | Ora dell'evento |
| `scenario` | ID della regola, e il nome della regola: il titolo dello scenario sul CrowdSec Hub, o il suo nome |
| `source.ip`, o `source.value` di un avviso `Ip` | IP principale |
| `target_fqdn` o `target_host` dell'avviso o dei suoi eventi, altrimenti la `machine` che nominano i suoi eventi | Host di destinazione |
| `target_user`, `target_uri` | Utente e risorsa di destinazione |
| Il `type` della prima decisione | Stato: `Blocked` per un ban, `Challenge` per un captcha, `Logged` senza decisione o in modalità simulazione |
| Il comportamento dello scenario | Gravità, e le sue tattiche e tecniche MITRE ATT&CK |
| Tutto il resto, come `source.cn`, `source.as_name` e `events_count` | `attributes`: i campi dell'avviso appiattiti in chiavi puntate, i suoi primi 10 eventi per intero, e la lettura di OneUptime sotto `crowdsec.` |

Un avviso di CrowdSec non ha una gravità propria, quindi OneUptime la ricava da ciò che lo scenario rileva, come lo etichetta il CrowdSec Hub (`ssh:bruteforce`, `http:exploit`):

| Comportamento | Gravità |
| --- | --- |
| Un exploit, come una CVE o ciò che il componente AppSec ha bloccato, o ciò che fa un attaccante una volta dentro | High |
| Forza bruta, denial of service, frode, un accesso impossibile, o un comportamento che OneUptime non sa collocare | Medium |
| Scansioni, sondaggi, crawl, bot, spam e modifiche negli audit del cloud | Low |
| Gli scenari di test di CrowdSec stesso | Informational |

Con **Apri casi da** su **Alta e superiori**, gli exploit di CrowdSec aprono casi, e i suoi ban quotidiani di scanner e di chi tenta di indovinare le password restano eventi per le tue regole di rilevamento. Solo i rilevamenti di CrowdSec stesso aprono casi. Una decisione che qualcuno ha aggiunto con `cscli` o nella Console di CrowdSec, un indirizzo su una blocklist di CrowdSec, l'avviso di test e i ban di OneUptime stesso che ritornano sono Informational, e non ne aprono nessuno. Un avviso inviato due volte, come fa `cscli notifications reinject`, viene salvato una volta sola.

## Bloccare indirizzi con CrowdSec

Attiva **Blocca indirizzi con CrowdSec** su una connessione, e gli indirizzi, gli intervalli e le reti nella [blocklist](/docs/telemetry/security-cases#blocklist) del tuo progetto vengono bannati in CrowdSec. Ogni bouncer che legge la sua Local API, come i suoi bouncer per firewall, nginx e Traefik, blocca un indirizzo o un intervallo dove gira, come blocca i ban di CrowdSec stesso. I blocchi passano per le stesse approvazioni, gli stessi limiti della risposta automatica e la stessa **Revoca** di ogni altro punto in cui si applica la tua blocklist.

L'interruttore è disattivato su una nuova connessione. Per attivarlo:

1. Sull'host di CrowdSec, aggiungi una macchina per OneUptime; il comando ne mostra la password:

   ```bash
   sudo cscli machines add oneuptime --auto -f -
   ```

2. Lascia che OneUptime raggiunga la Local API, che ascolta su `127.0.0.1:8080` salvo diversa indicazione: imposta `api.server.listen_uri` nel `config.yaml` di CrowdSec, servila tramite TLS o dietro un proxy `https`, e lascia passare gli indirizzi di OneUptime nel tuo firewall.
3. Modifica la connessione, compila **URL della Local API** e **ID macchina**, inserisci la password in **Password della macchina**, attiva **Blocca indirizzi con CrowdSec** e salva. Una macchina che accede con un certificato TLS fornisce invece il suo **Certificato client** e la sua **Chiave client** (vedi [Accedere con un certificato TLS](#accedere-con-un-certificato-tls)). **Testa la connessione** verifica poi che la macchina acceda e legga i ban di OneUptime, senza cambiare nulla.

Come nasce un ban, e come finisce:

- Ogni blocco è una decisione di ban, creata come la crea `cscli decisions add`, con lo scenario `oneuptime/blocklist`. CrowdSec la conserva come decisione manuale, quindi non viene mai condivisa con la Central API di CrowdSec, a meno che tu non condivida le decisioni manuali. OneUptime legge e rimuove solo i propri ban, mai uno creato da una persona o da CrowdSec.
- Un blocco con una scadenza è un ban fino esattamente a quella scadenza, e CrowdSec lo revoca allora da solo, che OneUptime possa raggiungerlo o no. Un blocco fino alla revoca è un ban di 7 giorni, rinnovato quando restano 3 giorni o meno, così un ban che OneUptime non mantiene più finisce entro una settimana.
- **Revoca** rimuove il ban entro un minuto. Un ban rimosso in CrowdSec, con `cscli decisions delete` o un flush, viene ricreato entro pochi minuti finché il blocco dura.
- Un indirizzo o un intervallo su una delle allowlist di CrowdSec non viene mai bannato: il blocco lo mostra lì come non applicato, nominando l'allowlist, e un ban già creato viene rimosso appena un'allowlist contiene l'indirizzo.
- Gli indirizzi del tuo progetto, come i tuoi **Proxy attendibili**, i bilanciatori di carico e le reti perimetrali, non vengono mai bloccati da nessuna parte, CrowdSec compreso. Quando CrowdSec stesso ne banna uno, OneUptime lo segnala (vedi [Quando CrowdSec banna uno dei tuoi indirizzi](#quando-crowdsec-banna-uno-dei-tuoi-indirizzi)).
- Un dominio, un URL o un file non vengono inviati a CrowdSec.

Quando la Local API non è raggiungibile, in CrowdSec non cambia nulla: i ban che detiene restano, e finiscono quando finiscono. **Applicato su** nella **Blocklist** dice quando CrowdSec ha detenuto ogni blocco l'ultima volta, e come lo detiene, e OneUptime riprova dopo 1 minuto, poi aspetta ogni volta il doppio, fino a 30 minuti. Un nuovo blocco aspetta di poter essere creato.

### Verifica con captcha

Una verifica - **Sottoponi questa rete a verifica** in Campagne, **Verifica invece** su un caso, una policy di risposta automatica che sottopone a verifica - è una decisione `captcha` in CrowdSec appena attivi **Verifica con captcha** sulla connessione. Viene creata, riletta, rinnovata e revocata come un ban. Solo alcuni bouncer mostrano un captcha:

| Bouncer | Cosa fa con una decisione `captcha` |
| --- | --- |
| nginx, OpenResty | Mostra un captcha appena ha le chiavi di un provider di captcha (`CAPTCHA_PROVIDER`, `SITE_KEY`, `SECRET_KEY`). Fino ad allora fa ciò che dice il suo `FALLBACK_REMEDIATION`: bannare, a meno che tu non l'abbia cambiato. |
| Traefik | Mostra un captcha appena il suo provider di captcha è impostato (`captchaProvider`, `captchaSiteKey`, `captchaSecretKey`), e fino ad allora banna l'indirizzo. |
| Cloudflare Worker | Mostra Cloudflare Turnstile, in ogni zona le cui `actions` includono `captcha`. |
| Firewall | Niente: applica solo i ban (`supported_decisions_types: [ban]`), e lascia passare l'indirizzo. |

Con l'interruttore disattivato, una verifica non viene applicata in CrowdSec, e il suo **Applicato su** dice come cambiarlo. La verifica di una policy di risposta automatica, che ripiega su un blocco dove una verifica non può essere detenuta, lì è invece un ban.

### Le reti in base al loro AS

Un'intera rete in base al suo AS, come la sottopone a verifica **Sottoponi questa rete a verifica** in Campagne, è in CrowdSec una decisione con ambito `AS`, il cui valore è il solo numero (`64500` per `AS64500`): un captcha appena **Verifica con captcha** è attivo, e un ban per un blocco della rete. Viene riletta, rinnovata e revocata come la decisione di un indirizzo. La applica solo un bouncer che chiede alla Local API le decisioni per AS, come il bouncer Cloudflare Worker, che confronta l'AS di ogni richiesta. I bouncer per firewall, nginx, OpenResty e Traefik leggono solo indirizzi e intervalli, e l'**Applicato su** del blocco lo dice.

## Una Local API dietro la tua CA

Quando la Local API serve un certificato firmato dalla tua CA (`api.server.tls.cert_file` nel `config.yaml` di CrowdSec), incolla il certificato di quella CA in **Certificato della CA**, in **Altri campi** nel passaggio **Credenziali**, con un **URL della Local API** che inizia con `https`. OneUptime verifica allora il certificato della Local API solo rispetto a quella CA, controllandone comunque il nome e le date, e non salta mai la verifica. Senza di esso, il certificato della Local API viene verificato rispetto alle CA di cui OneUptime si fida per ogni richiesta.

### Accedere con un certificato TLS

Una macchina può accedere con un certificato client TLS invece che con una password, il mTLS di CrowdSec. Nessun comando `cscli` la aggiunge: la Local API crea la macchina la prima volta che accede, già convalidata, come `<the certificate's CN>@<OneUptime's address>`, quando:

- `api.server.tls.ca_cert_path` in `config.yaml` indica la CA che ha firmato il certificato;
- l'OU del certificato è una di quelle elencate in `api.server.tls.agents_allowed_ou`: `agent-ou`, a meno che tu non l'abbia cambiato.

Per esempio, con il certificato e la chiave della tua CA:

```bash
printf 'extendedKeyUsage=clientAuth\n' > client.ext
openssl req -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout oneuptime.key -out oneuptime.csr -subj "/OU=agent-ou/CN=oneuptime"
openssl x509 -req -in oneuptime.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 365 -extfile client.ext -out oneuptime.crt
```

Incolla `oneuptime.crt` in **Certificato client** e `oneuptime.key` in **Chiave client**, lascia vuoti **ID macchina** e **Password della macchina**, e salva. OneUptime conserva entrambi come conserva una password: cifrati, mai restituiti dall'API. Una chiave protetta da una passphrase viene rifiutata: salvala senza, con `openssl pkey -in oneuptime.key -out oneuptime-plain.key`. **Testa la connessione** indica la macchina con cui la Local API lo ha fatto accedere.

## Quando CrowdSec banna uno dei tuoi indirizzi

OneUptime non blocca mai un indirizzo che il tuo progetto considera suo - i suoi **Proxy attendibili**, bilanciatori di carico, reti perimetrali, sonde e gli indirizzi nominati nei suoi record - né in CrowdSec né altrove. CrowdSec però prende le sue decisioni: uno scenario che scatta sul traffico inoltrato dal tuo proxy può bannare l'indirizzo del proxy, e ogni bouncer taglia allora fuori tutti quelli che ci stanno dietro.

Quando un avviso inviato da CrowdSec contiene una decisione su uno di questi indirizzi - sua, di una persona o di una lista -, OneUptime lo segnala subito:

- l'evento di sicurezza dell'avviso si apre con questo, come in `CrowdSec banned your own address 203.0.113.10.`, e dice che cos'è l'indirizzo; i suoi attributi `oneuptime.crowdsec.own_address` lo nominano;
- si apre un caso a parte, High, qualunque sia l'**Apri casi da** della connessione, e un ban successivo dell'indirizzo vi si aggiunge finché è aperto. Una connessione non abilitata non ne apre nessuno;
- i tuoi Amministratori della sicurezza, o i tuoi Proprietari del progetto se non ce ne sono, ricevono via email un link al caso.

Un indirizzo privato conta solo dove uno dei tuoi record lo nomina, come un intervallo di proxy attendibili: il `crowdsecurity/whitelists` di CrowdSec stesso esclude gli intervalli privati per impostazione predefinita. Ciò che protegge un indirizzo viene nominato solo dove chiunque legga il caso può vederlo, quindi il nome di un host o di una risorsa cloud viene omesso.

Il **Piano di risposta** del caso contiene la correzione:

1. **Revoca il ban di CrowdSec** pone fine, tramite la connessione, a ogni decisione in vigore sull'indirizzo, chiunque l'abbia presa: un clic finché **Blocca indirizzi con CrowdSec** è attivo, per i Proprietari del progetto, gli Amministratori del progetto e gli Amministratori della sicurezza. Altrimenti il passaggio fornisce il comando da eseguire sull'host di CrowdSec:

   ```bash
   sudo cscli decisions delete --ip 203.0.113.10
   ```

2. Aggiungi l'indirizzo a un'allowlist sull'host di CrowdSec (CrowdSec 1.6.8 o successivo), così non verrà mai più bannato. Aggiungerlo revoca anche subito le decisioni di CrowdSec su di esso:

   ```bash
   sudo cscli allowlists create oneuptime-own-addresses -d "Your own addresses, from OneUptime"
   sudo cscli allowlists add oneuptime-own-addresses 203.0.113.10 -d "Your own address, from OneUptime"
   ```

Se l'indirizzo è quello di un proxy, CrowdSec lo ha bannato perché ha letto le richieste del proxy come proprie del proxy: fai registrare al server web dietro il proxy l'indirizzo client di ogni richiesta (il suo `X-Forwarded-For`), così CrowdSec giudica il client.

## Leggere le decisioni di CrowdSec

Un [feed di threat intel](/docs/telemetry/threat-intelligence) con origine **Decisioni di CrowdSec** legge le decisioni che detiene la tua Local API, come le legge uno dei suoi bouncer, e confronta con esse il resto dei tuoi eventi: un accesso, una sessione VPN o un flusso da un indirizzo che CrowdSec banna trova una corrispondenza, anche se CrowdSec non l'ha mai visto. Legge ogni decisione, chiunque l'abbia presa: i rilevamenti di CrowdSec stesso, la blocklist della community che riceve solo un Security Engine, la Console e le blocklist a cui è abbonata, e una persona con `cscli decisions add`.

:::steps
### Aggiungere un bouncer per OneUptime

Sull'host di CrowdSec, aggiungi un bouncer riservato a OneUptime; il comando mostra la sua chiave API:

```bash
sudo cscli bouncers add oneuptime-threat-intel
```

La chiave di un bouncer legge solo le decisioni. Non riutilizzare mai la chiave di un altro bouncer: la Local API tiene traccia del punto in cui ogni bouncer è arrivato nelle sue decisioni, e due lettori della stessa chiave perderebbero ciascuno ciò che è stato inviato all'altro.

### Lasciare che OneUptime raggiunga la Local API

La Local API ascolta su `127.0.0.1:8080` salvo diversa indicazione: imposta `api.server.listen_uri` nel `config.yaml` di CrowdSec, servila tramite TLS o dietro un proxy `https`, e lascia passare gli indirizzi di OneUptime nel tuo firewall. Un feed verifica il certificato della Local API rispetto alle CA di cui OneUptime si fida per ogni richiesta, e non accetta un certificato CA proprio: una Local API firmata dalla tua CA la legge una connessione (vedi [Una Local API dietro la tua CA](#una-local-api-dietro-la-tua-ca)), non un feed.

### Creare il feed

Apri **Prodotti → Eventi di sicurezza → Rilevamenti → Threat Intel**, fai clic su **Crea: Feed di threat intel**, scegli **Decisioni di CrowdSec** e compila il suo **URL della Local API**, come l'`api_url` di un bouncer, e la **Chiave API del bouncer**. Un nuovo feed CrowdSec viene letto ogni 5 minuti.
:::

Come il feed legge le decisioni:

- Tramite il flusso delle decisioni, `GET /v1/decisions/stream`, come un bouncer: ogni decisione in vigore alla sua prima interrogazione e una volta al giorno (`startup=true`), e nel frattempo ciò che è cambiato dall'ultima interrogazione. Chiede ogni decisione (`dedup=false`), su indirizzi e intervalli, e nessuna di quelle di OneUptime (`scenarios_not_containing=oneuptime/`).
- Ogni decisione è un indicatore, con il suo scenario come nome, finché la decisione dura: smette di corrispondere quando la decisione finisce, interrogato o no. Una decisione eliminata con `cscli decisions delete` smette di corrispondere all'interrogazione successiva.
- Una decisione su un intervallo, come quelle create dalle blocklist della Console, corrisponde a ogni indirizzo che contiene. Una decisione in simulazione, che CrowdSec non applica da nessuna parte, non viene letta.
- I ban di OneUptime stesso, creati con lo scenario `oneuptime/blocklist` quando [Bloccare indirizzi con CrowdSec](#bloccare-indirizzi-con-crowdsec) è attivo, non vengono mai riletti come indicatori, quindi un blocco non torna mai come intelligence che lo blocca di nuovo.
- Quando un'interrogazione fallisce, la Local API potrebbe aver già fatto avanzare il bouncer, quindi l'interrogazione successiva rilegge ogni decisione. Lo stesso fa la prima interrogazione dopo un nuovo **URL della Local API** o una nuova **Chiave API del bouncer**.

Le decisioni sono di CrowdSec: puoi usare ciò che riceve il tuo Security Engine nei tuoi strumenti, ma mai ridistribuirlo. Gli indicatori di un feed vengono confrontati solo con gli eventi del suo progetto, e mai condivisi con un altro progetto.

## Leggere le blocklist di CrowdSec

La CrowdSec Console fornisce le blocklist a cui la tua organizzazione è abbonata come integrazione Raw IP List: un indirizzo per riga, dietro nome utente e password. Un [feed di threat intel](/docs/telemetry/threat-intelligence) le legge, e confronta i tuoi eventi con esse:

1. Nella CrowdSec Console, crea un'integrazione Raw IP List. L'aggregazione IP può restare attiva: un intervallo che crea, come `198.51.100.0/24`, corrisponde a ogni indirizzo che contiene. Copia il suo endpoint, il nome utente e la password.
2. In OneUptime, apri **Prodotti → Eventi di sicurezza → Rilevamenti → Threat Intel**, fai clic su **Crea: Feed di threat intel** e scegli **Elenco di indicatori**.
3. Incolla l'endpoint come **URL dell'elenco**, scegli **Nome utente e password** in **Accesso** e incolla entrambi. Con il piano Community di CrowdSec, che consente un download al giorno, imposta **Intervallo di interrogazione (minuti)** su `1440`.

Le liste sono di CrowdSec: puoi usarle nei tuoi strumenti, ma non ridistribuirle. OneUptime non offre alcuna lista propria.

## Testare la connessione

**Testa la connessione** sulla riga di una connessione, e **Prova queste impostazioni** nel modulo, vengono eseguiti nel processo dell'API, non in un worker in background. Eseguono questi controlli, in ordine:

| Controllo | Cosa verifica |
| --- | --- |
| **Configurazione** | Le impostazioni sono tutte vuote, oppure indicano una Local API e una macchina - il suo ID e la sua password, o il suo certificato client e la sua chiave - e sono ben formate: ogni certificato in PEM, la chiave client quella del certificato, e usati via `https`. Non viene contattato nulla quando questo fallisce. |
| **Reach CrowdSec's Local API** | `GET /health` risponde, e via `https` il suo certificato è valido: firmato dal tuo **Certificato della CA** quando ne hai fornito uno. Senza una Local API impostata, il controllo dice che la connessione riceve solo avvisi, e i tre successivi non vengono eseguiti. |
| **Sign in to the Local API** | `POST /v1/watchers/login` accetta la macchina e la sua password, o il suo certificato client, e indica la macchina con cui ha effettuato l'accesso. |
| **Read CrowdSec's allowlists** | `GET /v1/allowlists` risponde, e quanti indirizzi e intervalli contengono. Una Local API precedente alla 1.6.8, che non ne ha, supera il controllo. |
| **Block with CrowdSec** | Solo con **Blocca indirizzi con CrowdSec** attivo: la macchina può rileggere le decisioni di OneUptime, e quante sono in vigore. Il controllo non cambia nulla. |
| **Background workers**, **Security event storage** | Il lato di OneUptime stesso: un processo prende i job della coda Worker, che mettono i tuoi blocchi in CrowdSec, e l'archivio degli eventi di sicurezza, dove finiscono gli avvisi di CrowdSec, risponde. |
| **Alerts received** | Per una connessione salvata: quando è arrivato l'ultimo avviso. Nessuno finora è un avvertimento, con le istruzioni per inviare un avviso di test. |

Un test non banna né rimuove mai nulla. **Copia il rapporto** copia l'elenco dei controlli come JSON, senza la password né i token.

## Risoluzione dei problemi

L'**Integrità** della connessione mostra **In attesa di avvisi** finché non arriva il primo avviso, poi **Riceve avvisi**, per quanto tempo impieghi il successivo; **Casi in pausa** significa che la connessione non è abilitata. CrowdSec scrive ciò che il plugin ha risposto nel proprio log, `/var/log/crowdsec.log`, come `HTTP server returned non 200 status code`.

:::details Non arriva nessun avviso
- Esegui `sudo cscli notifications list`: `oneuptime` deve essere elencata, e attiva in un profilo. Una notifica che nessun profilo nomina non invia nulla.
- `401`: la chiave di acquisizione in `x-oneuptime-token` manca, è sbagliata o è scaduta, e `422`: è disattivata. Scegli una chiave in **Invia avvisi**, e copia di nuovo la notifica.
- `400`: l'indirizzo non nomina alcuna connessione CrowdSec di questo progetto. Copia l'indirizzo da **Invia avvisi** della connessione: termina con l'ID della connessione.
- Niente di niente nel log: l'host di CrowdSec non riesce a raggiungere il tuo OneUptime. Controlla il suo HTTPS in uscita, e il suo proxy.
:::

:::details Testa la connessione fallisce su Reach CrowdSec's Local API
`CrowdSec Local API health check could not be completed` significa che non ha risposto nulla: la Local API ascolta su `127.0.0.1` per impostazione predefinita, quindi OneUptime non può raggiungerla finché `api.server.listen_uri` e il tuo firewall non lo consentono. Un avvertimento secondo cui risponde tramite `http` significa che la password della macchina attraversa la rete in chiaro: servi la Local API tramite TLS, o mettile davanti un proxy `https`.
:::

:::details Testa la connessione fallisce su Sign in to the Local API
`CrowdSec Local API login failed (HTTP 401)` termina con cosa fare: controlla l'ID macchina e la password con `sudo cscli machines list`, convalida una macchina non ancora convalidata con `sudo cscli machines validate oneuptime`, o aggiungi una macchina che accede con una password. Salva una nuova password con **Aggiorna le credenziali**.

Con un certificato client, l'errore dice che cosa voleva la Local API: un'OU elencata in `api.server.tls.agents_allowed_ou`, un certificato firmato dalla CA in `api.server.tls.ca_cert_path`, o nessuna macchina che accede con una password con lo stesso nome. Rifai il certificato come in [Accedere con un certificato TLS](#accedere-con-un-certificato-tls), o modifica il `config.yaml` della Local API.
:::

:::details Un certificato viene rifiutato
`The Local API's certificate is signed by a CA OneUptime does not trust`: incolla in **Certificato della CA** il certificato della CA che ha firmato `api.server.tls.cert_file`. Quando la connessione ne contiene già uno, non è quello di quella CA: incolla quello giusto. Un certificato scaduto, non ancora valido o non emesso per il nome nell'**URL della Local API** viene segnalato come tale: rinnovalo, controlla entrambi gli orologi, o raggiungi la Local API con un nome elencato nel suo certificato. OneUptime non salta mai la verifica.

`The Local API refused the client certificate`: firmalo con la CA in `api.server.tls.ca_cert_path`, o creane uno nuovo se è scaduto o revocato. Una chiave protetta da una passphrase, o che non è quella del certificato, viene rifiutata prima di contattare qualsiasi cosa.
:::

:::details Un blocco non è applicato in CrowdSec
Passa il mouse sul suo **Applicato su**: nomina un'allowlist che contiene l'indirizzo, una verifica che CrowdSec non applica finché **Verifica con captcha** è disattivato, o l'errore della Local API. Un blocco detenuto da CrowdSec dice come lo detiene, e quali bouncer non lo applicano: il bouncer per firewall non mostra un captcha, e una rete in base al suo AS la applica solo un bouncer che legge le decisioni per AS. Finché la Local API non è raggiungibile, OneUptime continua a riprovare, e i ban che CrowdSec detiene già restano in vigore.
:::

:::details L'Ultimo errore di un feed Decisioni di CrowdSec dice che la Local API ha rifiutato la chiave API del bouncer
`HTTP 403: {"message":"access forbidden"}`: la Local API non conosce alcun bouncer con quella chiave. Verificala con `sudo cscli bouncers list`, aggiungine uno con `sudo cscli bouncers add oneuptime-threat-intel` e salva la sua chiave con **Aggiorna le credenziali** del feed. `could not be reached` significa che OneUptime non riesce a raggiungere l'**URL della Local API**: vedi [Leggere le decisioni di CrowdSec](#leggere-le-decisioni-di-crowdsec).
:::

:::details CrowdSec invia i suoi avvisi, ma nessuno viene salvato
OneUptime salva ciò che CrowdSec invia all'interno della stessa richiesta che lo porta, che ci siano o no worker in background: nulla viene salvato dopo. Quando non riesce a salvare un avviso, risponde `503` con `Retry-After`, e **Testa la connessione** mostra un controllo **Security event storage** fallito. Su un'installazione self-hosted, controlla che ClickHouse sia in esecuzione e che l'app possa raggiungerlo.
:::

## Prossimi passi

:::cards
- [Eventi di sicurezza](/docs/telemetry/security-events): Cerca, correla e genera avvisi su ciò che CrowdSec invia.
- [Casi di sicurezza](/docs/telemetry/security-cases): Gestisci i casi che aprono i rilevamenti di CrowdSec, e blocca a partire da essi.
- [Intelligence sulle minacce](/docs/telemetry/threat-intelligence): Confronta i tuoi eventi con le decisioni e le blocklist di CrowdSec.
- [Panoramica delle integrazioni](/docs/integrations/index): Gli altri strumenti che puoi collegare.
:::
