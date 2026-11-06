# Notifiche push

OneUptime avvisa le persone sul telefono tramite l'app mobile **OneUptime On-Call**, e nel browser tramite Web Push. I push mobili si basano su **Expo Push**: un'istanza self-hosted li invia per impostazione predefinita tramite il relay push di OneUptime, quindi le serve l'accesso di rete in uscita verso il relay e nessuna credenziale propria di Expo, Apple o Google.

:::cards
- [Scegli come inviare i push](#configurazione-self-hosted): Il relay push, oppure il tuo token di accesso Expo.
- [Apri il firewall](#accesso-di-rete): Gli indirizzi raggiunti dal tuo server e dai dispositivi delle tue persone.
- [Suona anche in modalità silenziosa](#avvisi-critici-di-reperibilità-superare-la-modalità-silenziosa): Fai suonare gli avvisi di reperibilità su un telefono silenziato.
- [Ripara i push che non arrivano mai](#risoluzione-dei-problemi): Che cosa significa ciascun errore di Expo.
- [Disattiva i push](#disattivare-i-push-per-lintero-server): Non inviare nulla tramite Expo, il relay o i browser.
- [Avvisa i telefoni senza Google](#push-nelle-reti-isolate-con-unifiedpush): Con un'app di push come ntfy, nella tua rete.
:::

## Come funziona

```mermaid title="Come un push raggiunge un telefono o un browser"
flowchart TB
    Server["Il tuo server<br/>OneUptime"]
    Relay["Relay push<br/>di OneUptime"]
    Expo["Expo Push"]
    APNs["Apple APNs"]
    FCM["Google FCM"]
    Phone["App OneUptime On-Call"]
    PushService["Il servizio push<br/>del browser"]
    Browser["Browser"]
    Server -->|"nessun<br/>EXPO_ACCESS_TOKEN"| Relay
    Server -->|"EXPO_ACCESS_TOKEN<br/>impostato"| Expo
    Relay --> Expo
    Expo --> APNs
    Expo --> FCM
    APNs --> Phone
    FCM --> Phone
    Server -->|"Web Push<br/>(VAPID)"| PushService
    PushService --> Browser
```

L'app mobile di OneUptime registra un token Expo Push presso il backend. Il backend invia le notifiche tramite il relay push di OneUptime, oppure direttamente a Expo quando `EXPO_ACCESS_TOKEN` è configurato. Expo inoltra i messaggi ad Apple APNs o a Google FCM per la consegna al dispositivo.

Le notifiche Web Push continuano a usare le chiavi VAPID e il protocollo Web Push.

## Configurazione self-hosted

Con l'app mobile ufficiale e il relay predefinito, sul server non servono credenziali Expo. Per la consegna diretta tramite Expo, configura `EXPO_ACCESS_TOKEN` con credenziali adatte al progetto Expo della tua app. Il Web Push richiede una coppia di chiavi VAPID, e OneUptime ne crea una propria.

| Variabile | Valore Helm | Predefinito | Che cosa fa |
| --- | --- | --- | --- |
| `PUSH_NOTIFICATION_RELAY_URL` | `pushNotification.relayUrl` | `https://oneuptime.com/api/notification/push-relay/send` | Dove vanno i push mobili finché `EXPO_ACCESS_TOKEN` non è impostato. |
| `EXPO_ACCESS_TOKEN` | `expo.accessToken` | Vuoto | Invia i push mobili direttamente a Expo, con il token del tuo progetto Expo. |
| `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED` | `pushNotification.relayServerEnabled` | Vuoto | Inoltra i push mobili di altri server OneUptime, con l'`EXPO_ACCESS_TOKEN` di questo server. Vuoto significa disattivato, a meno che `BILLING_ENABLED` sia `true`. |
| `VAPID_PUBLIC_KEY` | `vapid.publicKey` | Vuoto | La metà pubblica della coppia di chiavi con cui si iscrivono i browser. |
| `VAPID_PRIVATE_KEY` | `vapid.privateKey` | Vuoto | La metà privata, che firma ogni Web Push. |
| `VAPID_SUBJECT` | `vapid.subject` | Vuoto | Un indirizzo di contatto a cui i servizi push dei browser possono raggiungerti: un indirizzo `https://`, oppure `mailto:` e un indirizzo email. Vuoto significa `https://` e il tuo `HOST`. |

Finché entrambe le chiavi sono vuote, OneUptime crea la coppia da sé: `npm start` ne scrive una in `config.env`, e in qualsiasi altro caso, come su Kubernetes, OneUptime ne crea una al primo avvio e la conserva nel suo database, con la chiave privata cifrata. Per usare una coppia tua, imposta entrambe le chiavi. Conserva la coppia: i browser che si sono iscritti con una coppia di chiavi smettono di ricevere push quando cambia.

:::tabs
@tab Docker Compose
```bash title="config.env"
VAPID_PUBLIC_KEY=your-public-key
VAPID_PRIVATE_KEY=your-private-key
VAPID_SUBJECT=mailto:oncall@example.com
# Leave unset to send mobile pushes through the push relay.
EXPO_ACCESS_TOKEN=
```
@tab Kubernetes
```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  privateKey: your-private-key
  subject: mailto:oncall@example.com
# Leave empty to send mobile pushes through the push relay.
expo:
  accessToken:
```

:::details Conservare la chiave privata in un Secret
`vapid.privateKey` conserva la chiave privata nei valori della release, che Helm salva a ogni revisione. Per tenerla fuori dai valori, mettila in un Secret di Kubernetes nel namespace di OneUptime, sotto `privateKey`, e indica invece quel Secret:

```bash
kubectl create secret generic oneuptime-vapid \
  --namespace oneuptime \
  --from-literal=privateKey=your-private-key
```

```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  existingSecret:
    name: oneuptime-vapid
  subject: mailto:oncall@example.com
```

Imposta `vapid.privateKey` o `vapid.existingSecret.name`, non entrambi: il chart rifiuta i due insieme. Se il tuo Secret conserva la chiave privata sotto un'altra chiave, indica quella chiave in `vapid.existingSecret.privateKeyKey`. La chiave pubblica resta in `vapid.publicKey`: ogni browser la riceve.
:::
:::

## Accesso di rete

| Direzione | Destinazione | Protocollo / porta | Quando serve |
| --- | --- | --- | --- |
| OneUptime → relay push predefinito | `https://oneuptime.com/api/notification/push-relay/send`, `https://oneuptime.com/api/notification/push-relay/receipts` | HTTPS / TCP 443 | Push mobile quando `EXPO_ACCESS_TOKEN` non è impostato. |
| OneUptime → Expo | `https://exp.host/--/api/v2/push/send`, `https://exp.host/--/api/v2/push/getReceipts` | HTTPS / TCP 443 | Push mobile diretto quando `EXPO_ACCESS_TOKEN` è impostato. |
| OneUptime → servizio push del browser | L'endpoint HTTPS memorizzato nell'iscrizione push del browser | HTTPS / di norma TCP 443 | Web Push. |
| App mobile o browser → OneUptime | Il tuo nome host di OneUptime | HTTPS / TCP 443 | Accedere, registrare il dispositivo e aprire i link delle notifiche. |
| OneUptime e i telefoni → il tuo server push per UnifiedPush | L'indirizzo del server push che gestisci | HTTPS o HTTP / la porta del server push | Push ai telefoni Android tramite UnifiedPush. |

Se modifichi `PUSH_NOTIFICATION_RELAY_URL`, consenti il suo nome host di destinazione e la porta configurata. Un relay personalizzato deve implementare l'API di relay di OneUptime. Questi valori predefiniti e il passaggio tra relay e consegna diretta sono definiti nella [configurazione di OneUptime](https://github.com/OneUptime/oneuptime/blob/main/config.example.env) e nel [servizio push](https://github.com/OneUptime/oneuptime/blob/main/rust/crates/ou-notifications/src/push_support.rs). Le richieste dirette a Expo usano l'endpoint documentato nella [guida all'invio di Expo](https://docs.expo.dev/push-notifications/sending-notifications/). OneUptime legge le ricevute di consegna dal relay allo stesso indirizzo, con `/receipts` al posto di `/send`. Un relay senza quella route consegna comunque i push; un dispositivo la cui app è stata rimossa viene allora notato solo quando un push successivo verso di esso viene rifiutato.

Un server OneUptime self-hosted inoltra i push di altri server solo con `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED=true` e un proprio `EXPO_ACCESS_TOKEN`; senza questa impostazione risponde 404 a quell'indirizzo. Attivala solo sul server attraverso cui inviano gli altri tuoi server OneUptime, e lascia che solo quei server raggiungano quell'indirizzo.

Per il Web Push, consenti gli host effettivi degli endpoint di iscrizione dei browser usati dal tuo team. OneUptime accetta `fcm.googleapis.com`, `android.googleapis.com`, `jmt17.google.com`, `push.services.mozilla.com`, `notify.windows.com` e `push.apple.com`, compresi i loro sottodomini. Esempi tipici sono `updates.push.services.mozilla.com` e `web.push.apple.com`. L'[iscrizione push del browser](https://developer.mozilla.org/en-US/docs/Web/API/PushSubscription) fornisce la destinazione; consentire solo Expo o il relay di OneUptime non abilita il Web Push.

Consenti la risoluzione DNS e il TLS in uscita dal processo di OneUptime che invia le notifiche. Il suo trust store deve convalidare il certificato della destinazione, e i proxy devono lasciar passare le richieste API senza autenticazione interattiva. I provider di push non chiamano alcun webhook sul tuo server OneUptime, quindi il server può restare privato se i dispositivi degli utenti vi accedono tramite VPN o un'altra connessione privata. Un server senza accesso al suo relay o ai servizi push esterni non può consegnare queste notifiche.

La connettività dei dispositivi è un requisito a parte. I dispositivi iOS hanno bisogno di accedere ad APNs, di solito su TCP 5223 con ripiego su TCP 443; consulta i [requisiti di rete attuali di Apple](https://support.apple.com/en-us/102266) per gli intervalli di destinazione. I dispositivi Android hanno bisogno di accedere a FCM su TCP 5228–5230 e 443; usa le [indicazioni attuali di Google su host e firewall](https://firebase.google.com/docs/cloud-messaging/network-configuration). Queste porte dei dispositivi non devono essere aperte in ingresso su OneUptime, e il flusso lato server usa il relay o Expo invece di collegarsi direttamente ad APNs/FCM.

:::steps
1. Controlla DNS e HTTPS dal container o dal pod che invia le notifiche verso la destinazione della tua modalità di consegna: il relay, Expo o il servizio push di un browser.
2. Invia un test da **Impostazioni utente > Metodi di notifica > Notifiche push** con **Notifica di test**, e verifica che arrivi su un dispositivo registrato. Per il Web Push, prova ogni browser separatamente.
3. Controlla gli errori del relay, di Expo o del Web Push nei log di OneUptime; un invio riuscito all'API non conferma da solo la consegna al dispositivo.
:::

Per i push mobili, OneUptime legge anche la ricevuta di consegna di Expo circa 15 minuti dopo ogni push: un push che non ha mai raggiunto il dispositivo compare allora come non consegnato nel log dei push e, per un avviso di reperibilità, nella cronologia della reperibilità.

## Inviare un push di prova

Un master admin può controllare i push dal lato del server: **Invia push di prova**, in **Admin Dashboard > Impostazioni > Notifiche push**, invia un push di prova ai telefoni e ai browser che ha registrato, e a nessun altro. Quando non può partire nulla, dice perché: i push sono disattivati, non c'è nulla di registrato o il server non ha chiavi VAPID per un browser.

## Disattivare i push per l'intero server

Se nulla deve uscire dalla tua rete tramite Expo, il relay push o il servizio push di un browser, un master admin può disattivare i push in **Admin Dashboard > Impostazioni > Notifiche push**: disattiva **Send push notifications** e conferma.

Finché i push sono disattivati:

- Nulla viene inviato via push a telefoni o browser, in nessun progetto. Vale anche per i telefoni che ricevono i loro avvisi tramite [UnifiedPush](#push-nelle-reti-isolate-con-unifiedpush).
- Nessun dispositivo può essere registrato. La scheda **Notifiche push** di ogni persona, in **Impostazioni utente > Metodi di notifica**, indica che i push sono disattivati, e «Come contattarmi» non offre dispositivi push.
- Un avviso tramite una regola push non viene inviato. Il log di reperibilità della persona riporta `Push notification not sent: Push notifications are turned off on this server.`
- La prontezza della reperibilità considera inutilizzabili i dispositivi push, e il ripiego li salta. Chi ha come unico metodo verificato un dispositivo push risulta irraggiungibile.

Per continuare a raggiungere le persone sul telefono, aggiungi un [canale personalizzato](/docs/self-hosted/custom-notification-channels) per la tua app o il tuo gateway. Ogni server OneUptime rilegge l'interruttore entro 10 secondi da una modifica. Quando i push vengono riattivati, i dispositivi si registrano di nuovo dall'app mobile al suo prossimo avvio, oppure dal browser. I canali personalizzati della Enterprise Edition supportano sia i webhook HTTP sia, in modo nativo, i [broker MQTT](/docs/self-hosted/custom-notification-channels#trasporto-tramite-broker-mqtt), per consegnare push ai telefoni nelle reti isolate.

## Avvisi critici di reperibilità (superare la modalità silenziosa)

Per impostazione predefinita una notifica push obbedisce al telefono: un telefono in silenzioso resta in silenzio, e Non disturbare trattiene la notifica. Per chi è reperibile è il comportamento sbagliato alle 3 di notte, quindi l'app mobile offre un'impostazione per dispositivo – **Settings > Notifications > Critical On-Call Alerts** – che permette *solo agli avvisi di reperibilità* di emettere un suono nonostante entrambi.

L'ambito è volutamente ristretto. Possono farlo solo gli avvisi prodotti da una regola di notifica della reperibilità. Le iscrizioni dei proprietari, gli avvisi di note pubblicate, gli aggiornamenti di cambio di stato e le notifiche dei monitor non vengono mai elevati, qualunque cosa dica questa impostazione.

```mermaid title="Quando un avviso di reperibilità suona in modalità silenziosa"
flowchart TB
    Page["Un avviso di reperibilità"]
    Rule{"La sua regola di reperibilità<br/>è su «Avviso critico»?"}
    Device{"Critical On-Call Alerts<br/>attivo su questo dispositivo?"}
    OS{"Il sistema del telefono<br/>consente gli avvisi critici?"}
    Loud["Emette un suono nonostante la<br/>modalità silenziosa e Non disturbare"]
    Quiet["Consegnato in silenzio,<br/>come ogni altro push"]
    Page --> Rule
    Rule -->|"sì"| Device
    Rule -->|"no"| Quiet
    Device -->|"sì"| OS
    Device -->|"no"| Quiet
    OS -->|"sì"| Loud
    OS -->|"no"| Quiet
```

Perché un avviso superi la modalità silenziosa devono essere vere quattro condizioni. Se ne manca anche una, l'avviso viene comunque consegnato – solo in silenzio.

1. **La persona l'ha attivato per quel dispositivo.** Memorizzato per dispositivo, disattivato per impostazione predefinita, in `UserPush.isCriticalAlertEnabled`. Il telefono e il tablet di una stessa persona sono decisioni separate. Le versioni dell'app successive alla 1.6.0 lo comunicano di nuovo a ogni apertura, come disattivato finché le impostazioni del telefono stesso non consentono gli avvisi critici, così l'elenco dei dispositivi mostra ciò che il telefono farà davvero.
2. **La regola di reperibilità che ha inviato l'avviso lo chiede.** In **Impostazioni utente > Come contattarmi**, ogni regola che notifica un telefono è impostata su «Avviso critico», il valore predefinito, o su «Standard», che segue le impostazioni audio del telefono – così una persona può essere svegliata per un incidente critico e avvisata in silenzio per uno minore. Memorizzato per regola in `UserNotificationRule.pushNotificationLevel`.
3. **Il server contrassegna l'avviso come critico.** Invia il payload del suono critico di APNs più `interruptionLevel: critical` per iOS, e punta a un canale di notifica critico per Android: `oncall_critical`, o il canale proprio dell'allarme scelto (vedi [Scegliere il suono di allarme](#scegliere-il-suono-di-allarme)).
4. **Il sistema operativo lo consente**, ed è qui che le due piattaforme differiscono.

:::tabs
@tab iOS
Gli avvisi critici su iOS richiedono l'entitlement `com.apple.developer.usernotifications.critical-alerts`, che Apple concede per account sviluppatore, su richiesta, alle app che avvisano le persone di eventi urgenti. Richiedilo tramite il [modulo di richiesta Critical Alerts di Apple](https://developer.apple.com/contact/request/notifications-critical-alerts-entitlement/).

L'app ufficiale **OneUptime On-Call** dell'App Store ha l'entitlement dalla **versione 1.5.0**. Le versioni precedenti non ce l'hanno, e iOS non offre mai loro gli avvisi critici, quindi aggiorna l'app prima di attivare l'impostazione.

Se compili l'app da solo, l'entitlement è facoltativo. Un profilo di provisioning non può portare un entitlement che non è stato concesso al team, e una build che ne dichiara uno che non può portare **non si firma**. Solo il profilo `production` in `packages/MobileApp/eas.json` lo attiva, perché Apple l'ha concesso al team che pubblica l'app ufficiale. Un fork che firma con il proprio team Apple deve rimuovere quella voce `env` finché Apple non concede l'entitlement anche a quel team. Una volta concesso, attivalo durante la build:

```bash
EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT=true npx expo prebuild
```

oppure aggiungi `EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT: "true"` al blocco `env` del profilo di build in `packages/MobileApp/eas.json`.

Sul dispositivo, attiva **Settings > Notifications > Critical On-Call Alerts** nell'app e consenti gli avvisi critici quando iOS lo chiede. iOS aggiunge un interruttore **Critical Alerts** per l'app, in **Settings > Notifications > OneUptime On-Call** nelle impostazioni di iOS, solo dopo che l'app ha chiesto il permesso, quindi quell'interruttore non c'è prima che tu attivi l'impostazione nell'app. Se rifiuti la richiesta, puoi consentire gli avvisi critici più tardi con quell'interruttore nelle impostazioni di iOS.

Su una build senza l'entitlement, iOS non mostra né la richiesta né l'interruttore, e la schermata delle impostazioni dell'app dice che questa versione dell'app non può ricevere avvisi critici. Non manda la persona a cercare un interruttore che iOS non mostra.
@tab Android
Android non prevede un passaggio di approvazione del produttore, ma l'esclusione da Non disturbare viene concessa dall'utente in una schermata di sistema invece che tramite una richiesta nell'app. Quando una persona attiva l'impostazione, l'app le apre **Settings > Notifications > Do Not Disturb access** e ricontrolla al suo ritorno.

Nelle versioni successive alla 1.8.0, l'app riproduce un avviso critico come una **sveglia**, al volume della sveglia del telefono. Se si sente dipende da come è stato silenziato il telefono:

| Il telefono è su | Quasi tutti i telefoni Android | Telefoni Samsung |
| --- | --- | --- |
| Non disturbare, o una modalità che lo attiva | Suona | Suona, con il telefono su Suono |
| Vibrazione o Silenzioso | Suona | Resta muto |
| Non disturbare che silenzia anche le sveglie | Può restare muto | Può restare muto |

- **Samsung**: su Vibrazione e su Silenzioso, il telefono non riproduce alcun suono di notifica, quindi nessun avviso suona. Per una notte tranquilla, lascialo su Suono e attiva Non disturbare, o una modalità come quella per il sonno.
- **Non disturbare** lascia passare le sveglie, a meno che qualcuno non le abbia disattivate lì. Dove sono disattivate, un avviso suona comunque con l'accesso descritto sopra, purché il telefono sia su Suono e la modalità non abbia un proprio elenco di app consentite.

La schermata delle impostazioni dell'app dice quando qualcosa sul telefono terrebbe muto un avviso, e che cosa fare. Fino alla versione 1.8.0, un avviso critico suona solo attraverso Non disturbare, e resta muto su Vibrazione e su Silenzioso su ogni telefono.

Il server non deve essere aggiornato per questo. Indica il canale di notifica `oncall_critical`, o quello dell'allarme scelto, come prima, e l'app riproduce l'avviso sul canale sveglia che tiene per quello. Android congela il suono di un canale quando il canale viene creato per la prima volta, quindi l'aggiornamento porta canali nuovi e mantiene l'importanza, la vibrazione e il suono che qualcuno aveva scelto per quelli vecchi.
:::

Per verificare che funzioni, invia una notifica di test al dispositivo da **Impostazioni utente > Metodi di notifica > Notifiche push**. Se il dispositivo ha gli avvisi critici attivi, anche il test viene inviato come avviso critico – quindi silenzia prima il telefono, come è silenziato di notte, e sentirai se un avviso vero ti raggiungerebbe. Lo stesso elenco mostra se ogni dispositivo ha gli avvisi critici attivi e, per un telefono che non li ha, come attivarli.

### Scegliere il suono di allarme

Un avviso critico riproduce il suono di avviso critico del telefono, a meno che la persona non ne scelga un altro. Nell'app, **Settings > Notifications > Alarm Sound**, visibile quando Critical On-Call Alerts è attivo, offre cinque allarmi più forti pensati per svegliare: Klaxon, Siren, Digital alarm, Smoke alarm e Rising alarm, che parte piano e diventa sempre più forte. Ognuno si può ascoltare prima di sceglierlo. La scelta appartiene al dispositivo ed è memorizzata in `UserPush.criticalAlertSound`, e anche la notifica di test la riproduce.

- **iOS**: l'avviso indica il suono, e iOS lo riproduce dall'app nonostante la modalità silenziosa, al volume scelto nella stessa schermata: 25%, 50%, 75% o 100%, il valore predefinito. Il volume è memorizzato in `UserPush.criticalAlertVolume`.
- **Android**: ogni allarme ha un proprio canale di notifica, perché Android fissa il suono di un canale quando il canale viene creato. Il server indica il canale dell'allarme scelto (`oncall_critical_klaxon`, `oncall_critical_siren` e così via), e l'avviso suona al volume della sveglia del telefono.

Un dispositivo mantiene il suono di sistema finché non esegue una versione dell'app che offre la scelta, così a un'app più vecchia non viene mai inviato un allarme che non ha.

Su Android, nelle versioni successive alla 1.8.0, **Ring Until Answered**, sotto Alarm Sound, fa suonare un avviso critico finché la persona non lo apre o lo scarta, per 10 minuti al massimo. È disattivato finché la persona non lo attiva, e la scelta resta sul telefono: il server invia l'avviso come prima. iOS riproduce il suono di un avviso una volta.

### Ripetere un avviso fino al riconoscimento

Una regola push può inviare di nuovo il suo avviso finché qualcuno non lo riconosce. In **Impostazioni utente > Come contattarmi**, imposta **Ripeti fino al riconoscimento** quando aggiungi una regola push, o cambialo in seguito nella riga della regola: ogni minuto, oppure ogni 2, 3, 5, 10, 15 o 30 minuti. L'avviso viene inviato di nuovo a quell'intervallo, al massimo altre 10 volte, e si ferma non appena l'incidente, l'avviso o l'episodio viene riconosciuto. Un avviso che continua dopo un riconoscimento, come un nuovo avviso, si ripete finché non risponde qualcuno che ha avvisato o finché l'incidente, l'avviso o l'episodio non viene risolto: [Quando avvisano più policy](/docs/on-call/policies#quando-avvisano-più-policy) li elenca. Memorizzato per regola in `UserNotificationRule.repeatEveryMinutes`, dove 0, il valore predefinito, invia l'avviso una sola volta.

## Risoluzione dei problemi

### Le notifiche push non arrivano

- Assicurati che l'app mobile sia stata compilata con EAS Build (Expo Go non supporta le notifiche push)
- Verifica che il dispositivo sia registrato nella tabella `UserPush` del tuo database
- Controlla i log del server OneUptime per gli errori dell'API Expo Push
- Conferma che il dispositivo abbia una connessione internet attiva e i permessi di notifica abilitati
- Controlla **Impostazioni utente > Metodi di notifica > Notifiche push**: un dispositivo contrassegnato come **Non riceve notifiche** ha smesso di riceverle e va registrato di nuovo (vedi sotto)

### Nessun interruttore Critical Alerts nelle impostazioni di iOS

- Aggiorna OneUptime On-Call dall'App Store. Le versioni precedenti alla 1.5.0 sono state compilate senza l'entitlement degli avvisi critici di Apple, e iOS non mostra alcun interruttore Critical Alerts per loro
- Attiva **Settings > Notifications > Critical On-Call Alerts** nell'app. iOS aggiunge l'interruttore alle proprie impostazioni solo dopo che l'app ha chiesto il permesso, e l'app lo chiede quando questa impostazione viene attivata
- Rimuovere e aggiungere di nuovo regole di notifica della reperibilità o dispositivi push non cambia nulla. L'impostazione appartiene all'app sul dispositivo, non a una regola

### Gli avvisi critici non superano la modalità silenziosa

- Controlla che l'interruttore sia attivo per **quel** dispositivo – l'impostazione è per dispositivo, e una reinstallazione o un nuovo telefono configurato da zero crea una nuova registrazione del dispositivo (un telefono configurato da un backup del vecchio subentra nella registrazione del vecchio telefono non appena questo non riceve più notifiche, con l'impostazione che aveva l'app)
- Controlla la regola di reperibilità di quella gravità in **Impostazioni utente > Come contattarmi**: una regola push impostata su «Standard» segue le impostazioni audio del telefono, qualunque cosa dica l'interruttore del dispositivo
- **iOS**: conferma che la build abbia l'entitlement degli avvisi critici di Apple (vedi sopra), e che Critical Alerts sia consentito in iOS Settings > Notifications > OneUptime On-Call
- **Android**: aggiorna OneUptime On-Call. Fino alla versione 1.8.0, un avviso critico resta muto su un telefono in vibrazione o in silenzioso, qualunque siano le impostazioni dell'app
- **Samsung**: lascia il telefono su Suono. Su Vibrazione e su Silenzioso non riproduce alcun suono di notifica, qualunque siano le impostazioni dell'app; Non disturbare, o una modalità come quella per il sonno, tiene tranquilla la notte e lascia suonare gli avvisi
- **Android**: conferma che l'app abbia l'accesso a Non disturbare in Settings > Notifications > Do Not Disturb access, e che le sveglie siano consentite in Non disturbare e in ogni modalità che lo attiva
- **Android**: se hai scelto un suono di allarme, anche il suo canale di notifica deve poter superare Non disturbare; la schermata Alarm Sound dell'app indica quando non può
- La schermata delle impostazioni indica quale di questi manca; legge lo stato attuale dal sistema operativo invece di fidarsi di quanto l'app ha richiesto l'ultima volta, e comunica al server ciò che trova

### Push contrassegnati come «non consegnati»

Che Expo accetti un push non significa che abbia raggiunto il dispositivo: Apple o Google possono ancora rifiutarlo. OneUptime legge la ricevuta di consegna di ogni push mobile circa 15 minuti dopo l'invio, tramite il relay push quando `EXPO_ACCESS_TOKEN` non è impostato. Quando la ricevuta segnala un errore, il log dei push e la cronologia della reperibilità dell'avviso passano da inviato a **Push notification not delivered**, con il codice di errore di Expo:

- `DeviceNotRegistered`: l'app mobile è stata rimossa dal dispositivo, oppure il suo token push non è più valido. Vedi la sezione successiva.
- `MessageRateExceeded`: al dispositivo sono state inviate troppe notifiche in poco tempo. I push successivi verso di esso vengono inviati come di consueto.
- `MessageTooBig`: la notifica era più grande di quanto accettino i servizi push. OneUptime accorcia le notifiche perché ci stiano, quindi non dovrebbe succedere; segnalalo se succede.
- `InvalidCredentials` o `MismatchSenderId`: le credenziali push del progetto Expo che ha inviato il push non sono valide. Con `EXPO_ACCESS_TOKEN`, controlla le credenziali push del tuo progetto Expo; con il relay predefinito, contatta il supporto di OneUptime. Ogni push verso quel tipo di telefono allora non riesce, quindi anche l'Admin Dashboard dice che i push non funzionano.

Quando Expo rifiuta subito un push, il log dei push ne riporta immediatamente il motivo. Tramite il relay push funziona allo stesso modo: il relay trasmette il codice di errore di Expo invece di rispondere con un errore del server.

### Errori «DeviceNotRegistered» nei log

Expo segnala `DeviceNotRegistered` quando l'app mobile è stata rimossa dal dispositivo o il token push del dispositivo non è più valido. Di solito lo indica nella ricevuta di consegna di un push, che OneUptime legge circa 15 minuti dopo il push, e a volte rifiuta subito il push. In entrambi i casi OneUptime smette di inviare a quel dispositivo. Viene contrassegnato come non più in grado di ricevere notifiche invece di essere eliminato, quindi le sue regole di notifica restano, e il log dei push e la cronologia della reperibilità dell'avviso non arrivato ne indicano il motivo. **Impostazioni utente > Metodi di notifica > Notifiche push** lo mostra come **Non riceve notifiche**. Gli altri dispositivi e metodi di notifica del suo proprietario continuano a ricevere gli avvisi.

Per recuperare il dispositivo, aprici l'app mobile con l'accesso effettuato. L'app si registra di nuovo, il che rinnova il suo token push presso Expo, e il dispositivo torna a ricevere le notifiche con le sue regole. Se l'app è stata rimossa, reinstallala ed effettua l'accesso. Una ricevuta per un push inviato prima che l'app si registrasse di nuovo non contrassegna il dispositivo. Quando un'app mobile aggiornata viene configurata su un nuovo telefono da un backup del vecchio, comunica a OneUptime il token push che aveva prima; se il dispositivo del vecchio telefono non riceve più notifiche, il nuovo telefono subentra con le sue regole.

Tramite il relay push (senza `EXPO_ACCESS_TOKEN`) funziona allo stesso modo: il relay segnala `DeviceNotRegistered` quando invia un push, e legge le ricevute di consegna che la tua istanza gli chiede.

Se nulla di tutto questo aiuta, scrivici a [hello@oneuptime.com](mailto:hello@oneuptime.com) con gli errori dei tuoi log di OneUptime.

### L'Admin Dashboard dice che i push non funzionano

L'Admin Dashboard dice che i push non funzionano quando le notifiche push del server non partono più: il relay push, Expo Push o Web Push le ha rifiutate o non era raggiungibile. Lo dice anche quando una ricevuta di consegna dice che Apple o Google hanno rifiutato le credenziali push, anche se Expo continua ad accettare i push. Indica da quando, e che cosa è stato risposto o cosa fare. Un push rifiutato da un solo dispositivo, come uno verso un'app disinstallata, non conta. Appena un push riparte, i push risultano funzionanti; dopo credenziali rifiutate, solo quando una ricevuta dice che un push verso quel tipo di telefono, iPhone o Android, è stato consegnato, circa 15 minuti dopo il suo invio. Invia un push di prova per verificarlo.

## Push nelle reti isolate con UnifiedPush

Il Web Push del browser (VAPID) passa comunque dai server push cloud dei produttori di browser (`fcm.googleapis.com`, `push.services.mozilla.com`, `web.push.apple.com` e `notify.windows.com`), quindi non è isolato dalla rete.

Un telefono Android senza Google Play Services, o in una rete senza accesso a Internet, può ricevere i suoi avvisi tramite [UnifiedPush](https://unifiedpush.org). Un'app di push sul telefono, come [ntfy](https://docs.ntfy.sh), fa il lavoro del servizio push di Google: resta collegata a un server push gestito da te, e OneUptime invia gli avvisi a quel server. Il telefono ha bisogno di una versione di OneUptime On-Call successiva alla 1.8.0.

:::steps
1. Avvia un server push, per esempio un `ntfy` self-hosted, raggiungibile da OneUptime e dai telefoni. Indica il tuo server OneUptime nel suo `visitor-request-limit-exempt-hosts`, così accetta molti avvisi in una volta.
2. Se l'accesso al tuo server `ntfy` è limitato, permetti a chiunque di scrivere negli argomenti che usa per UnifiedPush: `ntfy access '*' 'up*' write-only`. Aggiungi un utente per i telefoni, che possa leggerli: `ntfy user add phones` e `ntfy access phones 'up*' read-only`.
3. Se il server push ha un indirizzo privato, permetti a OneUptime di inviargli i push: `webhooks.allowPrivateNetwork: true` in Helm o `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` in Docker Compose. Se il suo certificato è firmato dalla tua autorità di certificazione, imposta anche `ssl.trustedCaBundle` o `TRUSTED_CA_CERTIFICATES_FILE`.
4. Su ogni telefono installa l'app `ntfy` e aprila una volta. Nelle sue impostazioni rendi il tuo server quello predefinito e, se l'accesso è limitato, aggiungi l'utente. Disattiva l'ottimizzazione della batteria per l'app.
5. Installa OneUptime On-Call, accedi e consenti le notifiche. Su un telefono senza il servizio push di Google, l'app si registra da sola presso l'app di push. Un telefono che ha il servizio push di Google ma non può raggiungerlo ha bisogno dell'app compilata senza Google: `EXPO_ANDROID_DEGOOGLED=true`, vedi `packages/MobileApp/RELEASING.md`.
6. Chiudi l'app e invia un test al telefono con **Notifica di test**, in **Impostazioni utente > Metodi di notifica > Notifiche push**.
:::

Gli avvisi si vedono e suonano come tramite Google, con gli avvisi critici e con i pulsanti per riconoscere ed eseguire l'escalation. Un server OneUptime fino alla 19.0.0 li invia come normali notifiche, senza i pulsanti. Dopo un riavvio, un telefono non riceve avvisi finché non viene sbloccato una prima volta.

Ogni avviso è cifrato per il telefono a cui è destinato (RFC 8291, `aes128gcm`), quindi il server push e l'app di push non possono leggerlo. OneUptime non invia una chiave VAPID, e un server push che la richiede non si può usare.

Se il server push risponde HTTP `404` o `410`, OneUptime segna il dispositivo come uno che non riceve notifiche e ne conserva le regole di reperibilità. Se l'app di push viene rimossa o termina la registrazione del telefono, il telefono mostra una notifica che dice che gli avvisi non lo raggiungono più e cosa fare.

Per gli ambienti che vietano del tutto i runtime mobili multipiattaforma, abbina i [canali di notifica personalizzati](/docs/self-hosted/custom-notification-channels#trasporto-tramite-broker-mqtt) della Enterprise Edition tramite MQTT al [modello Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion), scritto in puro Kotlin, oppure usa un [gateway per SMS e chiamate](/docs/self-hosted/sms-and-call-gateway) interno.

## Passaggi successivi

:::cards
- [App mobili](/docs/mobile-desktop-apps/index): Installa l'app OneUptime On-Call ed effettua l'accesso.
- [Risoluzione dei problemi dell'app mobile](/docs/mobile-desktop-apps/faq-troubleshooting): Risolvi i problemi di accesso e di notifica sul telefono.
- [Regole di escalation](/docs/on-call/escalation-rules): Decidi chi viene avvisato, e quando.
- [Accesso alla rete privata](/docs/self-hosted/private-network-access): Che cosa può raggiungere il tuo server nella tua rete.
- [Metriche di consegna delle notifiche](/docs/self-hosted/notification-delivery-metrics): Contare le notifiche push che Apple e Google accettano e quelle che rifiutano.
:::
