# Edizione Enterprise

OneUptime è costruito da un unico repository e viene distribuito in due edizioni:

- **Community Edition**: tutta la piattaforma di monitoraggio, incidenti e osservabilità, compreso il single sign-on SAML e OpenID Connect, open source sotto licenza Apache 2.0 e gratuita da ospitare in proprio a qualsiasi scala.
- **Enterprise Edition**: la Community Edition più i moduli enterprise della directory [`ee/`](https://github.com/OneUptime/oneuptime/tree/main/ee) del repository. Questi moduli aggiungono il provisioning SCIM e funzionalità di governance e di amministrazione dell'istanza. Sono rilasciati sotto la [OneUptime Enterprise License](https://github.com/OneUptime/oneuptime/blob/main/ee/LICENSE), e l'uso in produzione richiede una licenza Enterprise per il vostro numero di utenti.

Le due edizioni sono immagini container separate. L'immagine Community non contiene codice di `ee/`. OneUptime Cloud esegue la Enterprise Edition, e nel cloud è il vostro piano a decidere quali di queste funzionalità ottenete.

```mermaid title="Un repository, due immagini"
flowchart TB
    Core["Tutto ciò che sta fuori da ee/<br/>Licenza Apache 2.0"]
    Modules["I moduli di ee/<br/>OneUptime Enterprise License"]
    Community["Immagine Community<br/>APP_TAG=release"]
    Enterprise["Immagine Enterprise<br/>APP_TAG=enterprise-release"]
    Core --> Community
    Core --> Enterprise
    Modules --> Enterprise
```

> [!NOTE]
> **Il single sign-on è presente in ogni edizione.** L'accesso SAML e OIDC per progetti e pagine di stato, l'SSO globale e «Require SSO to sign in» fanno parte della Community Edition, e nessuno stato della licenza li disattiva.

Questa pagina spiega cosa include ogni edizione, come eseguire la Enterprise Edition, come funzionano le licenze e cosa succede quando cambiate edizione.

:::cards
- [Confrontare le edizioni](#cosa-include-ogni-edizione): Cosa aggiunge la Enterprise Edition.
- [Eseguire l'immagine Enterprise](#eseguire-la-enterprise-edition): Un'unica impostazione, su Kubernetes o Docker Compose.
- [Attivare una licenza](#licenze): Online con una chiave, oppure offline con un token firmato.
- [Quando una licenza scade](#quando-una-licenza-scade-o-manca): Cosa si ferma, cosa non si ferma mai e come tutto riprende.
:::

## Cosa include ogni edizione

| Funzionalità | Community | Enterprise | OneUptime Cloud |
| --- | --- | --- | --- |
| Monitoraggio, avvisi, incidenti, reperibilità, pagine di stato, log, metriche, trace, eccezioni, dashboard, flussi di lavoro, funzionalità di IA, API e Terraform | Sì | Sì | Tutti i piani |
| Accesso con password, autenticazione a due fattori, team, ruoli predefiniti e chiavi API | Sì | Sì | Tutti i piani |
| [SSO SAML e OpenID Connect](/docs/identity/sso) per l'accesso ai progetti | Sì | Sì | Piano Scale e superiori |
| SSO SAML e OpenID Connect per l'accesso alle pagine di stato private | Sì | Sì | Piano Scale e superiori |
| [SSO e OIDC globali (per tutta l'istanza)](/docs/identity/global-sso) | Sì | Sì | Non applicabile |
| [Provisioning SCIM](/docs/identity/scim) per progetti e pagine di stato | No | Sì | Piano Scale e superiori |
| Impostazioni di conformità dei team | No | Sì | Piano Scale e superiori |
| Log di audit | No | Sì | Piano Enterprise |
| Sostituzioni della conservazione: conservazione per tipo di telemetria (log, trace, metriche, profili, con regole per gravità del log e stato della trace) e conservazione per servizio e per risorsa | No | Sì | Piano Scale e superiori |
| Ruoli personalizzati: insiemi di autorizzazioni a cui date un nome una volta e che assegnate ai team e alle chiavi API | No | Sì | Piano Scale e superiori |
| Liste di IP consentiti per pagine di stato, dashboard pubbliche e moduli | No | Sì | Piano Scale e superiori |
| Controlli di accesso delle pagine di stato: per quanto tempo i lettori di una pagina di stato privata restano connessi, e chi può iscriversi | No | Sì | Piano Scale e superiori |
| Nascondere «Powered by OneUptime» sulle pagine di stato | No | Sì | Piano Scale e superiori |
| Dashboard **Integrità di OneUptime** dell'amministrazione: panoramica dell'istanza, code in background, PostgreSQL, Valkey, cluster ClickHouse e ingestione della telemetria | No | Sì | Non applicabile |
| **Console di query** dell'amministrazione | No | Sì | Non disponibile |
| Avvisi sullo stato di salute di PostgreSQL e Valkey (Redis) | No | Sì | Non applicabile |
| [Backup](/docs/installation/backups) di PostgreSQL e ClickHouse su uno storage di vostra proprietà, secondo una pianificazione, con ripristino | No | Sì | Non applicabile |
| [Canali di notifica personalizzati](/docs/self-hosted/custom-notification-channels): avvisare le persone tramite un vostro servizio, come l'app della vostra azienda | No | Sì | Non applicabile |
| [Durata della sessione](/docs/self-hosted/session-length): per quanto tempo le persone restano connesse, e per quanto tempo senza usare OneUptime | No | Sì | Non applicabile |
| [Aiuto e supporto](/docs/self-hosted/help-and-support): indirizza e-mail di supporto, chat, collegamenti di aiuto, feedback, inviti per l'app mobile e messaggi di accesso al tuo team | No | Sì | Non applicabile |
| Vista della capacità di ClickHouse, avvisi sulla capacità e pulizia automatica del disco | Sì | Sì | Non applicabile |
| Integrità di OneUptime: ciò che richiede attenzione, la capacità con avvisi via email, le notifiche di interruzione e il log di integrità | Sì | Sì | Non applicabile |
| Stato delle migrazioni, pacchetto di supporto, log di diagnostica, sonde globali, attese di lock di PostgreSQL, perché i job in background non sono riusciti, cosa ha richiesto attenzione e quando, e cosa è cambiato sul server, nell'Admin Dashboard | Sì | Sì | Non applicabile |
| Gestione della licenza Enterprise, dei posti e delle istanze | No | Sì | Non applicabile |

Il single sign-on comprende «Require SSO to sign in» per i progetti, le pagine di stato private e l'intera istanza, in entrambe le edizioni.

Ogni edizione ha la conservazione predefinita della telemetria del progetto, in **Impostazioni del progetto > Telemetria e APM > Conservazione dei dati**. Le sostituzioni della conservazione sono ciò che la Enterprise Edition aggiunge in più.

Su OneUptime Cloud una funzionalità a pagamento si può sempre disattivare, con qualsiasi piano. Una sostituzione della conservazione che una prova (o il passaggio a un piano inferiore) ha lasciato impostata continua ad applicarsi alla nuova telemetria, quindi sotto il piano Scale le pagine della conservazione la mostrano sotto la scheda di aggiornamento con un pulsante **Rimuovi sostituzione**. La rimozione funziona con ogni piano; impostarne di nuovo una richiede il piano Scale. La telemetria già memorizzata mantiene la conservazione con cui è stata memorizzata. Allo stesso modo, **Impostazioni del progetto > Sicurezza > SSO** mostra l'interruttore **Richiedi l'SSO per l'accesso** sotto la sua scheda di aggiornamento finché il progetto richiede ancora l'SSO, così da poterlo disattivare.

I ruoli personalizzati, le liste di IP consentiti, i controlli di accesso delle pagine di stato e una riga «Powered by OneUptime» nascosta funzionano allo stesso modo: ciò che una prova o un piano inferiore ha lasciato impostato continua ad applicarsi, e le relative impostazioni lo mostrano sotto la scheda di aggiornamento con un pulsante per rimuoverlo.

Le righe «Non applicabile» riguardano funzionalità di amministrazione dell'istanza. Su OneUptime Cloud è OneUptime a gestire l'istanza per voi.

## Eseguire la Enterprise Edition

Entrambe le edizioni usano la stessa configurazione, gli stessi database e gli stessi dati. Cambiare edizione cambia l'immagine che eseguite e nient'altro. Non serve alcuna migrazione, in nessuna delle due direzioni.

:::tabs
@tab Kubernetes
Impostate il tipo di immagine nel vostro `values.yaml`:

```yaml title="values.yaml"
image:
  type: enterprise-edition
```

Poi aggiornate come di consueto:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Il chart scarica quindi la variante `enterprise-` di ogni tag di immagine, per esempio `oneuptime/app:enterprise-release`, oppure `enterprise-<version>` quando fissate `image.tag`. Impostate `image.type: community-edition` (il valore predefinito) per eseguire la Community Edition.
@tab Docker Compose
Impostate `APP_TAG` nel vostro `config.env`:

```bash title="config.env"
APP_TAG=enterprise-release
```

Usate `enterprise-<version>` per fissare una release. Poi scaricate le immagini e riavviate:

```bash
npm run update
```

Per tornare alla Community Edition, impostate `APP_TAG=release` **e** `IS_ENTERPRISE_EDITION=false`. Finché `IS_ENTERPRISE_EDITION=true` è impostato, `npm run update` riporta `APP_TAG` a `enterprise-release`, e l'immagine Community si rifiuta di avviarsi.
:::

### `IS_ENTERPRISE_EDITION` è deprecata

È l'immagine che eseguite a decidere l'edizione. `IS_ENTERPRISE_EDITION` non attiva più le funzionalità enterprise e verrà rimossa in una release futura. Potete lasciarla non impostata.

Impostare `IS_ENTERPRISE_EDITION=true` sull'immagine Community **non** attiva le funzionalità enterprise. L'app invece **si rifiuta di avviarsi**, così un aggiornamento che finisce sull'immagine Community non può mai fermare in silenzio il provisioning SCIM (deprovisioning compreso) e la registrazione di audit. L'errore vi dice cosa impostare: `APP_TAG=enterprise-<version>` per mantenere la Enterprise Edition, oppure `IS_ENTERPRISE_EDITION=false` per eseguire la Community Edition. Con Helm questo non può succedere: il chart ricava la variabile da `image.type`.

`ONEUPTIME_EDITION=community` fa funzionare l'immagine Enterprise come la Community Edition. È utile per provare un passaggio all'edizione inferiore prima di farlo. L'immagine Enterprise imposta da sé `ONEUPTIME_EDITION=enterprise`; non sostituitela con nient'altro che `community`.

## Licenze

Il file [`LICENSE`](https://github.com/OneUptime/oneuptime/blob/main/LICENSE) nella radice del repository stabilisce quale licenza copre cosa: tutto ciò che si trova nella directory `ee/` è sotto la [OneUptime Enterprise License](https://github.com/OneUptime/oneuptime/blob/main/ee/LICENSE), i componenti di terze parti mantengono le licenze con cui i loro proprietari li forniscono, e tutto il resto è sotto la licenza Apache 2.0.

Una nuova installazione della Enterprise Edition funziona come **prova di 14 giorni**, contata dal primo avvio della Enterprise Edition da parte dell'installazione. La prova serve alla valutazione: l'uso in produzione della Enterprise Edition richiede un abbonamento sotto la OneUptime Enterprise License. Attivate una licenza prima che la prova finisca: dopo, SCIM, la registrazione di audit e le sostituzioni della conservazione si fermano e la configurazione enterprise diventa di sola lettura (vedi [Quando una licenza scade o manca](#quando-una-licenza-scade-o-manca)). Per ottenere una licenza, scrivete a [sales@oneuptime.com](mailto:sales@oneuptime.com).

La licenza si gestisce da **Admin Dashboard > Impostazioni > Licenza**: lì i master admin la aggiungono, la aggiornano e la sostituiscono, e nessun altro può modificarla. L'**etichetta dell'edizione**, nell'intestazione del pannello amministratore e nel piè di pagina della Dashboard, mostra soltanto la situazione: lo stato della licenza e, per i master admin, l'uso dei posti e un pulsante **Gestisci licenza** che porta a quella pagina.

OneUptime Enterprise acquistato su AWS Marketplace, Microsoft Marketplace o Google Cloud Marketplace non richiede una chiave di licenza: l'abbonamento al marketplace ne è la licenza e fattura ogni utente a ore. Vedi [Marketplace cloud](/docs/installation/cloud-marketplaces).

### La pagina della vostra licenza

Quando OneUptime emette la vostra licenza, invia via e-mail a ciascun contatto della licenza un link alla pagina della licenza. Lì vedete la licenza, i suoi utenti e le installazioni che la usano, copiate o scaricate la chiave di licenza, create token di licenza offline e trovate i passaggi per applicare la licenza.

Ogni link è per la persona a cui è stato inviato e funziona per 14 giorni. Per averne uno nuovo, aprite [oneuptime.com/accounts/enterprise-license](https://oneuptime.com/accounts/enterprise-license) e inserite il vostro indirizzo e-mail: un link viene inviato solo a un contatto di una licenza. Per aggiungere o rimuovere un contatto, scrivete a [sales@oneuptime.com](mailto:sales@oneuptime.com).

Prima che la licenza scada, OneUptime scrive ai suoi contatti e ai master admin delle installazioni che si sincronizzano con essa: con settimane di anticipo, poi 14 giorni, 7 giorni e 1 giorno prima. Se scade, vengono avvisati il giorno stesso, una settimana prima della fine del periodo di tolleranza e alla sua fine. Ogni promemoria viene inviato una sola volta. Vengono avvisati anche, al massimo una volta a settimana, quando le vostre installazioni hanno più utenti di quanti la licenza ne consenta, e quando la licenza viene rinnovata: un'installazione attivata online recepisce il rinnovo da sola, mentre un'installazione isolata dalla rete ha bisogno di un nuovo token di licenza offline.

### Attivazione online (chiave di licenza)

:::steps
1. Accedete come master admin e aprite **Admin Dashboard > Impostazioni > Licenza**.
2. Inserite la vostra chiave di licenza e convalidatela.
:::

L'installazione verifica la chiave con OneUptime e memorizza la licenza che riceve. Da quel momento mantiene la licenza aggiornata con una sincronizzazione giornaliera. Usate **Aggiorna licenza** nella stessa pagina per ricevere subito le modifiche, come posti aggiuntivi o un rinnovo.

L'attivazione online richiede HTTPS in uscita dal server OneUptime verso `https://oneuptime.com`. Se il server raggiunge Internet solo tramite un relay, impostate `ENTERPRISE_LICENSE_SERVER_URL` sull'indirizzo `https://` del relay. Il relay deve inoltrare `/api/enterprise-license/` a oneuptime.com.

### Attivazione offline (installazioni isolate dalla rete)

Un'installazione senza una rotta verso Internet può usare un **token di licenza firmato** invece di una chiave:

:::steps
1. Accedete come master admin, aprite **Admin Dashboard > Impostazioni > Licenza**, passate all'attivazione offline e annotate l'**ID dell'istanza**.
2. Create un token di licenza offline per quell'ID dell'istanza sulla [pagina della vostra licenza](#la-pagina-della-vostra-licenza), oppure chiedetene uno a OneUptime ([sales@oneuptime.com](mailto:sales@oneuptime.com)).
3. Incollate il token nel campo del token e attivatelo.
:::

L'installazione verifica il token da sé, con le chiavi di firma di OneUptime incluse nella vostra release. Non contatta mai OneUptime. Un token emesso per un ID dell'istanza viene rifiutato da ogni altra installazione, e anche un token emesso senza ID dell'istanza (come quello che riceve un'installazione attivata online) viene rifiutato. Per rinnovare o aggiungere posti, attivate un nuovo token prima che quello attuale scada.

> [!IMPORTANT]
> **L'attivazione offline richiede una release che si fidi della chiave di firma delle licenze di OneUptime.** Se la vostra release non include ancora quella chiave, l'attivazione fallisce con «this build does not trust the key that signed this token». In tal caso attivate online, oppure aggiornate a una release che includa la chiave.

### Licenze offline dichiarative con GitOps

Le installazioni isolate dalla rete gestite con ArgoCD, Flux, Sealed Secrets o External Secrets Operator possono fornire in modo dichiarativo un token di licenza offline firmato, invece di incollarlo nell'Admin Dashboard. OneUptime verifica il token con gli stessi identici controlli della firma Ed25519 e dell'`instanceId`, gli dà la precedenza su qualsiasi licenza salvata in PostgreSQL e disattiva gli aggiornamenti manuali in conflitto in Impostazioni > Licenza.

:::tabs
@tab Kubernetes
Create un Secret che contenga il token firmato e fatevi riferimento nel vostro `values.yaml`:

```bash
kubectl create secret generic oneuptime-offline-license \
  --namespace oneuptime \
  --from-file=token=./oneuptime-enterprise-license.txt
```

```yaml title="values.yaml"
enterpriseLicense:
  offlineToken:
    existingSecret:
      name: oneuptime-offline-license
      key: token
```

Il chart monta il Secret in sola lettura nei pod in esecuzione, in `/etc/oneuptime/license/token`, e imposta `ENTERPRISE_LICENSE_TOKEN_FILE`. OneUptime rilegge il file montato a ogni ciclo di aggiornamento di 60 secondi, quindi aggiornare il Secret ruota o rinnova la licenza su ogni replica, senza tempi di inattività né riavvii dei pod.
@tab Docker Compose
Montate il file del token firmato nel container `app` e impostate `ENTERPRISE_LICENSE_TOKEN_FILE` (consigliato), oppure passate il token tramite `ENTERPRISE_LICENSE_TOKEN` in `config.env`:

```bash title="config.env"
ENTERPRISE_LICENSE_TOKEN_FILE=/run/secrets/oneuptime_license_token
```

Se sono impostate entrambe le variabili, `ENTERPRISE_LICENSE_TOKEN_FILE` ha la precedenza su `ENTERPRISE_LICENSE_TOKEN`. Se un file configurato non può essere letto, o contiene un token non valido, scaduto o che non corrisponde all'installazione, OneUptime rifiuta la licenza e non scrive il token in chiaro né nei log né nelle risposte HTTP.
:::

### Ambienti non di produzione, failover di emergenza e conteggio dei posti

- Ambienti non di produzione (sviluppo e staging): poiché ogni token offline è legato crittograficamente all'`instanceId` di una sola installazione, richiedete un token offline dedicato per ogni installazione di sviluppo o di staging isolata dalla rete. I token emessi con il claim di ambiente facoltativo `non-production` mostrano l'etichetta «Non di produzione» in Impostazioni > Licenza.
- Failover per il ripristino di emergenza: l'`instanceId` di un'installazione è salvato in `GlobalConfig`, in PostgreSQL. Ripristinare un backup di PostgreSQL su un cluster sostitutivo conserva quell'`instanceId`, quindi il token offline di produzione esistente resta valido subito dopo il ripristino. Un warm standby con un database PostgreSQL indipendente ha un proprio `instanceId` e ha bisogno di un proprio token offline finché non viene promosso da un backup o da una replica di produzione. Vedete [Ripristino di emergenza](/docs/installation/disaster-recovery#continuità-della-licenza-enterprise-offline-durante-un-ripristino-di-emergenza).
- Conteggio dei posti: ogni account utente di OneUptime (`User`) conta come un posto con licenza. I lettori delle pagine di stato private (`StatusPagePrivateUser`) non vengono mai conteggiati come posti.

### Cosa invia la sincronizzazione giornaliera della licenza

Un'installazione attivata online invia a OneUptime un rapporto al giorno. Contiene:

- la chiave di licenza;
- l'ID dell'istanza (un identificativo casuale generato dall'installazione) e il nome host con cui l'installazione è configurata (`HOST`);
- la versione di OneUptime eseguita dall'installazione;
- il numero di utenti dell'installazione;
- un **hash SHA-256** dell'indirizzo email di ogni utente, in minuscolo. OneUptime usa gli hash per contare come un solo posto una persona che ha account su più installazioni vostre. Gli indirizzi email in chiaro degli utenti normali non vengono mai inviati;
- gli indirizzi email dei **master admin** dell'installazione, così che OneUptime possa contattarvi per rinnovi e limiti di posti.

La risposta contiene la licenza come OneUptime la conosce quel giorno: nome dell'azienda, scadenza, limite di posti, numero complessivo di utenti su tutte le vostre installazioni e installazioni registrate sulla licenza. Le altre repliche dell'installazione recepiscono una modifica entro circa un minuto.

Quando attivate o aggiornate la licenza, l'installazione invia soltanto la chiave di licenza, l'ID dell'istanza, il nome host e la versione.

Non viene inviato nient'altro. Nessun dato di monitoraggio, telemetria, log o configurazione lascia l'installazione. La Community Edition non invia nulla di tutto ciò, e nemmeno un'installazione attivata offline.

### Quando una licenza scade o manca

Ogni funzionalità enterprise funziona durante la prova di 14 giorni e per 30 giorni dopo la scadenza di una licenza (il periodo di tolleranza). L'etichetta dell'edizione avvisa prima che finisca l'uno o l'altro. Dopo, **SCIM, la registrazione di audit e le sostituzioni della conservazione si fermano** finché non viene attivata una licenza, come sulla Community Edition, e la configurazione enterprise diventa di sola lettura. Il single sign-on non è una funzionalità enterprise: l'accesso SAML e OIDC, l'SSO globale e «Require SSO to sign in» funzionano allo stesso modo in ogni stato della licenza.

```mermaid title="Come una licenza passa da uno stato all'altro"
stateDiagram-v2
    state "Prova" as Trial
    state "Licenza valida" as Valid
    state "Periodo di tolleranza" as Grace
    state "Scaduta" as Lapsed
    [*] --> Trial: primo avvio
    Trial --> Valid: licenza attivata
    Trial --> Lapsed: la prova finisce
    Valid --> Grace: la licenza scade
    Grace --> Valid: licenza rinnovata
    Grace --> Lapsed: il periodo di tolleranza finisce
    Lapsed --> Valid: licenza attivata
```

| Stato | Cosa succede |
| --- | --- |
| **Licenza valida** | Ogni funzionalità enterprise funziona. Non si possono aggiungere nuovi utenti oltre il numero di posti in licenza. Gli utenti esistenti non vengono mai rimossi. |
| **Prova o periodo di tolleranza** (i primi 14 giorni di un'installazione senza licenza, o 30 giorni dopo la scadenza di una licenza), oppure un'installazione con una licenza la cui scadenza non è mai stata registrata | Ogni funzionalità enterprise funziona, e l'etichetta dell'edizione mostra un avviso. Durante il periodo di tolleranza dopo una scadenza, il limite di posti continua ad applicarsi. Un'installazione con una licenza senza scadenza registrata segue la stessa prova di 14 giorni di un'installazione senza licenza, e il limite di posti non viene applicato, perché il record di licenza che contiene è già incompleto. |
| **Dopo la prova o il periodo di tolleranza** (licenza scaduta, mancante o non valida, oppure una licenza che non include la funzionalità) | Il provisioning SCIM, la registrazione di audit e le sostituzioni della conservazione **si fermano** (vedi sotto). La configurazione enterprise diventa di **sola lettura**: potete vederla ed eliminarla, ma non crearla né modificarla. Una modifica funziona sempre, così potete reagire a un incidente: sostituire un token bearer SCIM. Le pagine delle impostazioni SCIM la offrono mentre tutto il resto è di sola lettura: **Reimposta il token Bearer** su una configurazione SCIM, che mostra il nuovo token una sola volta. Tramite l'API, inviate solo `bearerToken` (almeno 32 caratteri). La registrazione di audit non può essere attivata né estesa. Le dashboard Integrità di OneUptime di Enterprise e la Console di query sono bloccate. Il limite di posti non viene più applicato. |

Cosa si ferma quando una licenza scade:

- **Il provisioning SCIM si ferma.** Le richieste SCIM del vostro provider di identità vengono rifiutate, deprovisioning compreso, e i blocchi dei team SCIM vengono rimossi, così i team gestiti dai gruppi push di SCIM possono essere modificati a mano.
- **La registrazione di audit smette di registrare.** I log di audit registrati finora vengono conservati.
- **Le sostituzioni della conservazione smettono di applicarsi.** La nuova telemetria viene conservata per la conservazione predefinita del progetto. La telemetria già memorizzata mantiene la conservazione con cui è stata scritta. Potete ancora cancellare una sostituzione tramite l'API, ma non impostarne una.
- **Le pagine di stato mostrano di nuovo Powered by OneUptime.** Una pagina che nasconde la riga la mostra finché non viene attivata una licenza. L'impostazione viene conservata.
- **I backup pianificati e le prove di ripristino si fermano.** Non viene creato alcun nuovo backup. I backup già creati restano nella loro destinazione, e potete ancora ripristinarli ed eliminarli.
- **I canali personalizzati si fermano.** Nessun avviso né notifica viene inviato a un canale personalizzato, e nessuno viene offerto nelle regole di reperibilità. I canali e le regole che li usano vengono conservati, e potete ancora eliminare un canale.
- **Gli avvisi sullo stato di salute di PostgreSQL e Valkey si fermano.** Non vengono più inviati via email ai master admin. Le dashboard Integrità di OneUptime di Enterprise e la Console di query sono bloccate.
- **Aiuto e supporto torna ai valori predefiniti di OneUptime.** Ogni collegamento e messaggio mostra il valore predefinito di OneUptime finché non viene attivata una licenza. Le impostazioni salvate vengono mantenute.

Cosa **non** si ferma:

- **Il single sign-on.** L'accesso SAML e OIDC per progetti, pagine di stato private, l'intera istanza (SSO globale) e le app mobili, e «Require SSO to sign in», fanno parte di ogni edizione. Una licenza scaduta non cambia nulla di tutto ciò, e la configurazione del single sign-on resta modificabile.
- **Il monitoraggio di base non è mai interessato**: monitor, avvisi, incidenti, reperibilità, pagine di stato e telemetria continuano tutti a funzionare. Gli avvisi vengono ancora inviati tramite email, SMS, chiamata, notifica push e chat.
- **I master admin possono sempre accedere con la propria password.**
- **I ruoli personalizzati, le liste di IP consentiti e i controlli di accesso delle pagine di stato continuano ad applicarsi.** Potete rimuoverli, ma non crearli né modificarli.
- **Le durate della sessione continuano ad applicarsi.** Potete rimuoverle, ma non impostarle né modificarle.
- **Non viene eliminato nulla.** La configurazione SCIM, i log di audit e le sostituzioni della conservazione restano come sono.

**Tutto riprende non appena viene attivata una licenza**, senza riavvio: il provisioning SCIM, la registrazione di audit e le sostituzioni della conservazione tornano con la configurazione che avete. OneUptime li spegne solo quando sa che la licenza è scaduta. Finché non riesce a leggere lo stato della licenza, per esempio per un momento mentre il server si avvia, SCIM, la registrazione di audit e le sostituzioni della conservazione restano attivi.

> [!WARNING]
> **Se il vostro provider di identità esegue il deprovisioning degli utenti tramite SCIM, attivate una licenza prima che finisca la prova o il periodo di tolleranza.** Dopo, SCIM non esegue più il deprovisioning delle persone che rimuovete dal vostro provider di identità: i loro account OneUptime restano e, a meno che «Require SSO to sign in» si applichi a loro, chiunque possa ancora raggiungere la casella email di uno di quegli account può impostare una password e accedere. Se lasciate scadere la licenza, rimuovete voi stessi quegli utenti in OneUptime.

## Passare da Enterprise a Community

La vostra configurazione resta nel database. Tornare all'immagine Enterprise ripristina tutto com'era, purché l'installazione abbia una licenza valida o sia ancora nella prova o nel periodo di tolleranza. Il single sign-on non cambia: l'accesso SAML e OIDC, l'SSO globale e «Require SSO to sign in» funzionano allo stesso modo su entrambe le immagini. Sull'immagine Community:

- **SCIM si ferma.** I suoi endpoint di provisioning non esistono più, quindi le chiamate SCIM avviate dall'IdP falliscono. Questo include il deprovisioning SCIM.
- **I blocchi dei team SCIM vengono rimossi**, così i team che erano gestiti dai gruppi push di SCIM possono essere modificati a mano. All'avvio il server registra in quali progetti sono stati rimossi i blocchi dei team SCIM.
- **La registrazione di audit si ferma.** I log di audit registrati finora vengono conservati, ma le pagine dei log di audit mostrano un invito all'aggiornamento.
- **Le sostituzioni della conservazione smettono di applicarsi.** La nuova telemetria viene conservata per la conservazione predefinita del progetto, e le schede della conservazione in **Impostazioni del progetto > Telemetria e APM > Conservazione dei dati** e nella pagina delle impostazioni di ogni servizio e di ogni risorsa mostrano un invito all'aggiornamento. Le sostituzioni restano nel database e tornano ad applicarsi quando ritornate.
- **Le pagine di stato mostrano di nuovo Powered by OneUptime.** L'impostazione resta nel database e nasconde di nuovo la riga quando ritornate.
- **I ruoli personalizzati, le liste di IP consentiti e i controlli di accesso delle pagine di stato continuano ad applicarsi.** Le relative impostazioni mostrano un invito all'aggiornamento, con ciò che è ancora impostato e un pulsante per rimuoverlo.
- **Le durate della sessione smettono di applicarsi.** Ogni accesso dura come nella Community Edition. Le durate restano nel database e tornano ad applicarsi quando tornate indietro.
- **Aiuto e supporto torna ai valori predefiniti di OneUptime.** Le impostazioni salvate restano nel database e si riapplicano quando torni indietro.
- **Le pagine delle impostazioni enterprise mostrano un invito all'aggiornamento.** Tramite l'API potete ancora leggere ed eliminare la configurazione enterprise e reimpostare un token bearer SCIM, ma non creare né modificare nient'altro. La registrazione di audit non può essere attivata.
- **Le dashboard Integrità di OneUptime di Enterprise, la Console di query e gli avvisi sullo stato di salute di PostgreSQL e Valkey si fermano.** Il monitoraggio della capacità e la pulizia di ClickHouse, lo stato delle migrazioni e il pacchetto di supporto continuano a funzionare.

> [!CAUTION]
> **Prima di passare all'immagine Community un'installazione il cui provider di identità esegue il deprovisioning degli utenti tramite SCIM, verificate chi ha accesso.** Senza SCIM, le persone che rimuovete dal vostro provider di identità mantengono i loro account OneUptime e, a meno che «Require SSO to sign in» si applichi a loro, chiunque possa ancora raggiungere la casella email di uno di quegli account può impostare una password e accedere. Rimuovete prima quegli utenti.

## Risoluzione dei problemi

:::details L'app si rifiuta di avviarsi dopo un aggiornamento
`IS_ENTERPRISE_EDITION=true` è impostato sull'immagine Community. Impostate `APP_TAG=enterprise-<version>` per mantenere la Enterprise Edition, oppure `IS_ENTERPRISE_EDITION=false` per eseguire la Community Edition, poi eseguite di nuovo `npm run update`.
:::

:::details L'attivazione offline fallisce con «this build does not trust the key that signed this token»
La vostra release è stata compilata prima di fidarsi della chiave di firma delle licenze di OneUptime. Attivate online, oppure aggiornate a una release che includa la chiave.
:::

:::details Le richieste SCIM del vostro provider di identità vengono rifiutate
Sull'immagine Enterprise la licenza è scaduta: attivatene una, e il provisioning riprende senza riavvio. Sull'immagine Community gli endpoint SCIM non esistono affatto.
:::

## Passaggi successivi

:::cards
- [Aggiornamento](/docs/installation/upgrading): Passare a una nuova release, e tra le immagini delle edizioni.
- [SSO](/docs/identity/sso): Il single sign-on, in ogni edizione.
- [SSO globale](/docs/identity/global-sso): Un unico provider di identità per tutta l'istanza.
- [SCIM](/docs/identity/scim): Fornite utenti e team dal vostro provider di identità.
:::
