# Condivisione e sicurezza

Un modulo è aperto a chiunque abbia il suo link, e ogni invio può chiamare il tuo team di reperibilità o mettere una finestra di manutenzione nel tuo calendario. Questa pagina tratta la pagina **Condividi** del modulo — il link, la disattivazione del modulo, il messaggio dopo l'invio e la lista IP consentiti — e ogni altro controllo che una richiesta supera lungo il percorso. Spiega anche come pubblicare il modulo sul tuo dominio.

:::cards
- [Condividere il link](#condividere-il-link): Copialo, aprilo e reimpostalo quando arriva troppo lontano.
- [Un link per ogni modello](#un-link-per-ogni-modello): Un segnalibro per caso, un solo modulo dietro a tutti.
- [Solo chi accede](#solo-chi-accede): Invita le persone che possono aprire il modulo, o lascia che il tuo single sign-on le faccia accedere.
- [Domini personalizzati](#domini-personalizzati): Pubblica il modulo sul tuo dominio, con un certificato gratuito.
- [Cosa protegge un modulo](#cosa-protegge-un-modulo): Ogni controllo che una richiesta supera, in ordine.
- [Risoluzione dei problemi](#risoluzione-dei-problemi): Cosa significa ogni messaggio sulla pagina del modulo, e cosa fare.
:::

## La pagina Condividi

| Scheda | Cosa contiene |
| --- | --- |
| **Stato** | **Accetta invii** — se il link del modulo funziona. |
| **Link di condivisione** | Ogni indirizzo a cui risponde il modulo, ciascuno con **Copia link**, e **Reimposta link**. |
| **Chi può aprire questo modulo** | **Solo chi accede** — se solo le persone che scegli possono aprire il modulo, dopo aver effettuato l'accesso. |
| **Dopo l'invio** | Il **Messaggio di ringraziamento** che le persone vedono dopo l'invio, sotto il numero di ciò che il modulo ha creato. |
| **Altre impostazioni** | La **Lista IP consentiti**, chiusa finché non la apri. |

## Condividere il link

La scheda **Link di condivisione** elenca ogni indirizzo a cui risponde il modulo: prima i suoi [domini personalizzati](#domini-personalizzati), poi il suo link su OneUptime, come `https://oneuptime.com/accounts/form/<share-key>`:

- Ogni indirizzo apre il modulo in una nuova scheda del browser, come lo vedono gli altri, e **Copia link** accanto lo copia.
- Un dominio personalizzato che non funziona ancora è segnato come **Non ancora attivo**, con il motivo. Senza domini personalizzati, una riga sotto il link offre **Aggiungi un dominio personalizzato**.
- **Reimposta link** dà al modulo un nuovo link, dopo la tua conferma. Il vecchio link smette subito di funzionare e mostra il messaggio di non disponibilità, quindi tutti quelli con cui l'hai condiviso hanno bisogno di quello nuovo. Usalo quando un link è arrivato più lontano del dovuto. I domini personalizzati del modulo non contengono alcuna chiave, e continuano a funzionare.

Chiunque abbia il link può aprire il modulo e inviarlo, senza un account OneUptime e senza accedere. Aver effettuato l'accesso non cambia nulla: OneUptime sa chi ha inviato solo dal nome e dall'email digitati nel modulo. Quindi tratta il link come un numero di telefono del tuo team di reperibilità. Condividilo dove lo troveranno le persone che devono usarlo — una pagina della intranet, un runbook del supporto, un messaggio fissato in una chat — e non su un sito web pubblico, a meno che tu non voglia invii da chiunque.

Perché solo le persone che scegli aprano e inviino il modulo, attiva **Solo chi accede** — vedi [Solo chi accede](#solo-chi-accede).

Il link contiene una chiave casuale propria, non l'ID del modulo. In un'installazione self-hosted viene servito dal tuo host OneUptime, e funziona solo all'indirizzo configurato da `HTTP_PROTOCOL` e `HOST`: se aperto con un altro nome del server, o con il suo indirizzo IP, le richieste del modulo vengono rifiutate come provenienti da un altro sito web.

I link ai vecchi moduli di incidente, `/accounts/incident-form/<share-key>`, aprono lo stesso modulo al suo nuovo indirizzo.

### Un link per ogni modello

Ognuno dei [modelli](/docs/forms/building#modelli) del modulo ha un link proprio: il link del modulo con `?template=` e l'id del modello, come `https://oneuptime.com/accounts/form/<share-key>?template=<template-id>`. **Copia link** nella pagina **Modelli** del modulo lo copia. Apre il modulo compilato con quel modello, quindi un team può salvare un link per caso nei segnalibri mentre tu mantieni un solo modulo. Quando il mittente sceglie un altro modello, l'indirizzo nel suo browser lo segue, quindi il link che copia è il modulo come lo vede. Su un [dominio personalizzato](#domini-personalizzati), il link di un modello è il dominio con lo stesso `?template=`, come `https://report.acme.com/?template=<template-id>`, e **Reimposta link** lo lascia funzionare.

Il link di un modello è il link del modulo: funziona finché il modulo è in **Accetta invii**, e **Reimposta link** lo ritira insieme al resto. Un link che indica un modello che hai eliminato apre il modulo come se non ne indicasse nessuno — con il modello predefinito, se c'è.

### Disattivare un modulo

Per smettere di accettare invii senza eliminare il modulo, disattiva **Accetta invii**. Il link mostra allora "Questo modulo non è disponibile. Potrebbe essere stato disattivato oppure il link potrebbe non essere più valido.", e la scheda **Link di condivisione** ti ricorda che il modulo è disattivato. Riattivalo e lo stesso link funziona di nuovo. I domini personalizzati del modulo mostrano lo stesso messaggio finché è disattivato. Le richieste già ricevute restano aperte per [le persone che le seguono](/docs/forms/follow-ups).

### Il messaggio di ringraziamento

Dopo un invio, la pagina dice "Grazie — la tua risposta è stata inviata." e dà il numero di ciò che è stato creato, poi il tuo **Messaggio di ringraziamento**, in Markdown. Usalo per dire cosa succede dopo, e a chi rivolgersi quando qualcosa è urgente. Senza di esso, la pagina mostra solo il messaggio standard.

Un'immagine nella descrizione o nel messaggio di ringraziamento del modulo viene mostrata a tutti quelli che aprono il link finché il modulo è in **Accetta invii**. Disattiva il modulo, o togli l'immagine, e l'immagine torna privata, a meno che qualcos'altro che tutti vedono la contenga ancora.

## Solo chi accede

Attiva **Solo chi accede**, in **Chi può aprire questo modulo** nella pagina **Condividi** del modulo, perché solo le persone che scegli aprano e inviino il modulo. Attivarlo ti chiede di confermare. Da quel momento, ogni visitatore trova prima una pagina di accesso, sul link del modulo e su ogni dominio personalizzato. Mostra il nome del modulo e nient'altro: né le sue domande, né i suoi modelli, né il suo logo, né chi può accedere. Dopo l'accesso, il modulo dice chi ha effettuato l'accesso, con **Esci** accanto.

Apri **Utenti privati** nel menu laterale del modulo per aggiungere via e-mail le persone che possono accedere. Ognuna riceve via e-mail un invito il cui link le permette di scegliere una password. Il link è valido per 24 ore, e **Password dimenticata?** nella pagina di accesso ne invia uno nuovo. La tabella mostra chi è **Registrato**, quale invito è **Invito inviato** e l'**Ultimo accesso** di ciascuno. Rimuovere qualcuno, o una nuova password, lo disconnette ovunque alla sua richiesta successiva.

Apri **Single Sign-On** perché il tuo provider di identità faccia accedere le persone, con SAML o OpenID Connect. Ogni provider mostra i valori da incollare nel tuo provider di identità. Chiunque il tuo provider di identità ammetta diventa un utente privato al primo accesso. Disattivare un provider, o eliminarlo, disconnette tutti quelli a cui ha dato accesso. **Richiedi l'SSO per l'accesso** disattiva l'accesso con password: allora tutti accedono con il single sign-on, e chi ha effettuato l'accesso con una password viene disconnesso alla sua richiesta successiva.

Un accesso dura finché non resta inutilizzato per 30 giorni. I suoi cookie vengono inviati solo con le richieste del modulo stesso, quindi nessun altro sito può aprire o inviare il modulo con essi né disconnettere qualcuno. I tentativi di accesso sono limitati per ogni indirizzo e ogni account, e le pagine di accesso e di password dimenticata rispondono allo stesso modo, che un indirizzo possa accedere o no.

Un invio nomina solo il nome e l'e-mail scritti nel modulo, come per qualsiasi altro modulo, non l'utente privato che l'ha inviato. Un'immagine nella descrizione o nel messaggio di ringraziamento del modulo resta pubblica al suo indirizzo impossibile da indovinare finché il modulo accetta invii, come su una pagina di stato che chiede ai visitatori di accedere: è così che i browser degli utenti privati la caricano.

Su OneUptime Cloud, il single sign-on e **Richiedi l'SSO per l'accesso** richiedono il piano **Scale**. Nell'API, gli utenti privati e i provider di single sign-on sono record a sé: `/form-private-user`, `/form-sso` e `/form-oidc`, ciascuno con permessi che portano il suo nome.

## Domini personalizzati

Di base, un modulo è pubblicato al suo link, sull'indirizzo di OneUptime. Per pubblicarlo su un dominio tuo, come `report.acme.com`, apri la pagina **Domini personalizzati** del modulo, subito dopo **Condividi** nel suo menu laterale. Funziona come i [domini personalizzati di una pagina di stato](/docs/status-pages/branding-and-domains#domini-personalizzati).

Portare il modulo sul tuo dominio richiede tre passaggi, e solo i primi due spettano a te:

1. **Aggiungere il dominio**: digita l'indirizzo che le persone apriranno, come `report.acme.com`.
2. **Aggiungere i suoi record DNS** presso il tuo provider DNS. La finestra di dialogo **Configurazione DNS** li mostra: un record CNAME per l'indirizzo e, la prima volta che il progetto usa un dominio, un record TXT che dimostra che il dominio appartiene al progetto.
3. **Il certificato SSL gratuito viene emesso automaticamente** non appena il record viene trovato. Non c'è nessun pulsante da premere.

Quando il dominio funziona, la scheda **Link di condivisione** lo elenca sopra il link del modulo. Entrambi aprono lo stesso modulo.

### Aggiungere un dominio

Fai clic su **Aggiungi dominio personalizzato**. La finestra di dialogo chiede una sola cosa:

- **Dominio**: l'indirizzo completo che le persone apriranno, con il testo segnaposto `report.example.com`. Funziona anche un link incollato: viene tenuto solo il suo nome host. Per usare la radice di un dominio, digita il dominio stesso.
- **Altri campi**: chiuso. Aprilo solo per usare un certificato tuo: attiva **Carica certificato personalizzato** e incolla il **Certificato** e la sua **Chiave privata del certificato**. La chiave viene salvata cifrata e non viene più mostrata. Un certificato e una chiave che non vanno insieme vengono rifiutati, con il motivo sotto il campo sbagliato. Lo stesso vale per un certificato scaduto o non ancora valido, e per uno i cui nomi non coprono il dominio: un certificato wildcard copre i nomi di un livello sotto il proprio.

Fai clic su **Continua**. Se il progetto ha verificato il dominio su cui si trova l'indirizzo, in **Impostazioni del progetto** > **Avanzato** > **Domini**, il dominio viene aggiunto e si apre la sua **Configurazione DNS**. Altrimenti, OneUptime aggiunge quel dominio al progetto e la **Configurazione DNS** si apre anche con il suo record TXT, così lo verifichi lì stesso. Il nome di un dominio e il suo modulo sono fissati appena viene aggiunto, quindi **Modifica** cambia solo il suo certificato: per cambiare l'uno o l'altro, aggiungi il nuovo dominio ed elimina quello vecchio. Su un dominio che serve il tuo certificato, **Chiave privata del certificato** è vuota nella finestra **Modifica**: lasciala vuota per mantenere la chiave salvata, che è tutto ciò che serve a un certificato rinnovato con la stessa chiave, oppure incolla una nuova chiave. Su un dominio con il certificato gratuito, attivare **Carica certificato personalizzato** chiede la chiave.

Un dominio mostra una sola pagina di stato, una sola dashboard o un solo modulo, quindi un nome che uno di essi ha già, in qualsiasi progetto, viene rifiutato: "report.acme.com is already in use: a domain can show only one status page, dashboard or form. Choose another subdomain, or remove report.acme.com where it is used first."

### Configurazione DNS e Verifica ora

La finestra di dialogo **Configurazione DNS** mostra ogni record da aggiungere presso il tuo provider DNS, ogni campo con un pulsante per copiarlo: **Tipo** `CNAME`, **Nome** il dominio completo che hai aggiunto, e **Valore** il record CNAME della tua installazione, dopo il record TXT del dominio finché il progetto non l'ha verificato. Sotto ogni record, **Verifica ora** dice cosa ha cercato OneUptime e cosa ha ottenuto. Per un dominio radice, molti provider DNS non permettono un record CNAME: usa invece il record ALIAS, ANAME o CNAME flattening del tuo provider, con lo stesso valore.

OneUptime controlla ogni dominio non verificato, e quando trova il record ordina il certificato Let's Encrypt gratuito del dominio nello stesso controllo. Controlla ogni 15 minuti per la prima ora dopo l'aggiunta del dominio, ogni ora per il primo giorno, ogni giorno per i primi 30 giorni e poi ogni settimana. Se modifichi il dominio, o se **Verifica ora** non trova alcun record, si ricomincia da capo. Per controllare subito, fai clic su **Verifica ora**. Finché un dominio non funziona, la sua riga ha un'azione **Configurazione DNS** che apre la stessa finestra, dove **Verifica ora** ordina di nuovo anche un certificato non riuscito o scaduto, al massimo una volta per dominio ogni 15 minuti. Il rinnovo è automatico, molto prima che il certificato scada.

La colonna **Stato** dice a che punto è ogni dominio sulla strada verso HTTPS, con gli stessi dieci stati dei domini di una pagina di stato: vedi [Leggere la colonna Stato del dominio](/docs/status-pages/branding-and-domains#leggere-la-colonna-stato-del-dominio). Quando un ordine non è riuscito, il motivo è sulla riga sotto: di solito un record CAA del tuo dominio che non permette `letsencrypt.org` o, su un'installazione self-hosted, un server che Let's Encrypt non riesce a raggiungere sulla porta 80. Prima che un dominio smetta di aprirsi in HTTPS per una causa che solo il tuo progetto può risolvere, i Proprietari del progetto ricevono un'email, come per i domini di una pagina di stato.

Una volta ordinato un certificato gratuito per un dominio, la sua riga mostra **Reissue SSL**, che chiede a Let's Encrypt un certificato completamente nuovo prima del rinnovo automatico, una volta ogni 24 ore per dominio. Nel frattempo il modulo resta online con il certificato attuale. Un certificato che hai caricato lo rinnovi tu: modifica il dominio e incolla quello nuovo.

### Cosa mostra il dominio

Un dominio mostra il suo modulo alla radice, come `https://report.acme.com`, e nient'altro di OneUptime: nessuna pagina di accesso e nessun altro modulo. Ogni altro indirizzo del dominio apre il modulo alla radice, mantenendo la sua query, così anche il link di un modello funziona lì. La pagina è quella del modulo: il suo logo o nessuno, mai quello di OneUptime, il suo nome come titolo della scheda, con il tema chiaro e senza le analisi di OneUptime. Il captcha, i file e il messaggio di ringraziamento funzionano lì come sul link, e si applica ogni controllo di [Cosa protegge un modulo](#cosa-protegge-un-modulo), con il dominio come pagina propria del modulo.

- **Reimposta link** cambia solo il link del modulo su OneUptime: i suoi domini non contengono alcuna chiave, quindi continuano a funzionare.
- Disattivare **Accetta invii** chiude il modulo anche sui suoi domini, con il messaggio di non disponibilità.
- Eliminare il modulo elimina i suoi domini, e **Duplica modulo** non ne copia nessuno. Un dominio eliminato smette subito di mostrare il modulo.

### Su un'installazione self-hosted

I moduli usano il record CNAME delle pagine di stato: `STATUS_PAGE_CNAME_RECORD` in `config.env`, oppure `statusPage.cnameRecord` nel chart Helm. Per dare ai domini dei moduli una destinazione propria, imposta `FORM_CNAME_RECORD`: in `config.env` per Docker Compose, oppure con l'`extraEnv` dell'intero chart in Helm. Senza nessuno dei due, la pagina **Domini personalizzati** dice che i domini personalizzati non sono abilitati invece di mostrare un record, e OneUptime non verifica i domini dei moduli e non ordina certificati per loro.

Il server deve rispondere sulla porta 80, dove Let's Encrypt controlla ogni dominio. I certificati gratuiti sono attivi con `PROVISION_SSL=true` (`ssl.provision` nel chart Helm), oppure dietro un tuo proxy con `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` (`letsEncrypt.enabled: true`): OneUptime crea la sua chiave dell'account Let's Encrypt e la conserva, a meno che tu non ne imposti una tua in `LETS_ENCRYPT_ACCOUNT_KEY` (`letsEncrypt.accountKey` nel chart Helm). Un'installazione senza nessuna di queste non ordina certificati: il dominio di un modulo funziona appena il suo record è verificato, servito con l'HTTPS del tuo proxy o con un certificato che carichi. Con il captcha attivo, una chiave del sito che elenca i nomi host su cui funziona deve elencare anche i domini del modulo.

### Chi può gestire i domini

I Proprietari del progetto e gli Amministratori del progetto, e chiunque abbia **Edit Form**, possono aggiungere i domini di un modulo, controllarli, riemettere i loro certificati ed eliminarli. Possono farlo anche i permessi solo per i domini di un modulo, come **Edit Form Domain**: la [Panoramica dei moduli](/docs/forms/index#autorizzazioni) li elenca. Chiunque possa leggere un modulo vede i suoi domini, il loro **Stato** e il record in **Configurazione DNS**; per loro **Verifica ora** e **Reissue SSL** sono bloccati e dicono quale permesso serve. Una chiave API funziona allo stesso modo su `/form-domain`: `verify-cname`, `order-ssl` e `reissue-ssl` richiedono **Edit Form Domain** o **Edit Form**.

## Cosa protegge un modulo

```mermaid title="Aprire un modulo e inviarlo"
sequenceDiagram
    participant V as Browser del visitatore
    participant O as OneUptime
    V->>O: Apre il modulo, dalla sua pagina
    O-->>V: Domande, modelli e branding
    V->>O: Invia le risposte
    O->>O: Ogni controllo qui sotto, in ordine
    O-->>V: Il numero di ciò che è stato creato
```

Ogni richiesta supera questi controlli, in questo ordine:

1. La richiesta deve arrivare dalla pagina del modulo stesso, non da un altro sito web — vedi [Richieste da altri siti web](#richieste-da-altri-siti-web).
2. Deve rientrare nei limiti di frequenza.
3. Il modulo deve esistere, essere in **Accetta invii** e appartenere a un progetto con un piano che include i moduli.
4. Deve arrivare da un indirizzo della **Lista IP consentiti**, quando il modulo ne ha una.
5. Deve arrivare da uno degli utenti privati del modulo, dopo l'accesso, quando il modulo è impostato su **Solo chi accede** — vedi [Solo chi accede](#solo-chi-accede).
6. Un invio deve superare il captcha, quando l'istanza ha il captcha attivo.
7. Ogni risposta deve rientrare nei limiti di dimensione e adattarsi alla sua domanda — vedi [Creare un modulo](/docs/forms/building#limiti-di-dimensione).
8. Ciò che formano le risposte e le impostazioni deve poter essere creato: un incidente o un avviso ha bisogno di una gravità, un evento di una fine successiva al suo inizio.
9. Un invio deve rientrare nella quota oraria del modulo — vedi [Limiti di frequenza](#limiti-di-frequenza).
10. I suoi file devono rientrare nella quota oraria di file del modulo, subito prima di essere salvati.

Il logo e la favicon di un modulo fanno parte del modulo: vengono inviati dentro la risposta che lo apre, in base64, solo dopo che ha superato i primi cinque controlli, e mai da un indirizzo proprio. Nessuno può ottenerli senza il modulo, e nessun file può essere ottenuto tramite il suo id attraverso un modulo; i file stessi restano privati. Un modulo mostra solo immagini caricate nel proprio progetto: un file di un altro progetto viene rifiutato quando il modulo viene salvato, e non viene mai inviato alla sua pagina.

### Lista IP consentiti

Per limitare un modulo alle tue reti:

:::steps
1. Apri la pagina **Condividi** del modulo.
2. Apri **Altre impostazioni**, poi fai clic su **Modifica lista IP consentiti**.
3. Inserisci una rete per riga, e salva. La scheda le elenca poi sotto **Lista IP consentiti**.
:::

Ogni riga è una di queste:

| Voce | Esempio | Nota |
| --- | --- | --- |
| Un indirizzo IPv4 | `203.0.113.7` | |
| Un indirizzo IPv6 | `2001:db8::7` | Corrisponde comunque sia scritto, in maiuscolo o con gli zeri per esteso. |
| Un intervallo IPv4 o IPv6, in notazione CIDR | `10.0.0.0/8`, `2001:db8::/32` | Gli intervalli `/0` vengono rifiutati — lascia l'elenco vuoto per consentire ogni rete. |

Un indirizzo IPv4 deve essere scritto come tale: scritto alla maniera IPv6, come `::ffff:203.0.113.7`, viene rifiutato. L'elenco viene controllato ogni volta che viene salvato — dalla dashboard, dall'API, da Terraform o da un flusso di lavoro —, e una riga che non potrebbe mai corrispondere viene rifiutata con un messaggio che la indica. Lascia l'elenco vuoto per consentire tutte le reti. Non appena ha una voce, una richiesta il cui indirizzo non può essere determinato viene rifiutata.

Su OneUptime Cloud, impostare la lista IP consentiti richiede il piano **Scale** — sia quando un modulo viene creato con una tramite l'API sia quando viene modificato —, come la lista IP consentiti di una [dashboard pubblica](/docs/dashboards/sharing). Svuotarla funziona con qualsiasi piano. In self-hosting, modificarla fa parte della Enterprise Edition: nella Community Edition un elenco già impostato continua ad applicarsi e si può solo rimuovere.

### Richieste da altri siti web

Un browser dice a un server quale pagina ha inviato una richiesta. Quando la pagina di un altro sito web fa aprire o inviare un modulo al browser di un visitatore, la richiesta viene rifiutata con "This form can only be used from its own page." — prima che un limite di frequenza la conti, e qualunque sia il link, quindi la risposta non dice nulla su quali moduli esistono.

Una richiesta viene rifiutata quando la sua intestazione `Sec-Fetch-Site` è presente e dice qualcosa di diverso da `same-origin` o `none`, oppure quando la sua intestazione `Origin` è presente e non è il tuo indirizzo OneUptime — `HTTP_PROTOCOL` e `HOST`, con la porta quando `HOST` ne ha una. Un invio deve anche essere inviato come JSON (`application/json`); uno inviato come campi di modulo di una pagina web, o come testo semplice, viene rifiutato con "The request must be a JSON object holding the form's answers in "data".". Leggere un modulo richiede anche l'intestazione che la pagina del modulo aggiunge a ogni richiesta che fa, `X-OneUptime-Form: 1`: una pagina non può far aggiungere un'intestazione a un browser senza uno script, e lo script di un altro sito web che ne aggiunge una si tradisce con il suo `Origin`.

### Limiti di frequenza

Aprire un modulo e inviarlo sono limitati per indirizzo di rete, e l'invio è limitato anche per modulo:

- **Aprire un modulo** — per modulo da un indirizzo, e per indirizzo su tutti i moduli, con margine per un intero ufficio che apre il link nello stesso momento. Oltre l'uno o l'altro, la pagina mostra "Troppe richieste. Riprova più tardi." Se il limitatore di frequenza non è raggiungibile, i moduli si aprono comunque.
- **Inviare, per indirizzo** — per modulo da un indirizzo, e per indirizzo su tutti i moduli. Oltre l'uno o l'altro, il mittente vede "Troppe segnalazioni dalla tua rete. Attendi qualche minuto e riprova." Tutti quelli dietro uno stesso indirizzo — una rete d'ufficio, un gateway VPN — condividono questi limiti, e ogni invio conta, anche uno che poi viene rifiutato per una risposta sbagliata.
- **Inviare, per modulo** — quanti record può creare un modulo in un'ora, da tutti gli indirizzi insieme, così anche gli invii da molti indirizzi contemporaneamente possono chiamarti solo un numero limitato di volte all'ora. Conta solo un invio che ha superato tutti gli altri controlli, subito prima che venga creato il suo record. Oltre questo limite, tutti vedono "Questo modulo sta ricevendo troppi invii in questo momento. Riprova più tardi." finché la finestra non termina. **Reimposta link** fa partire il nuovo link con una quota nuova.
- **File, per modulo** — quanti megabyte di file può ricevere un modulo in un'ora, da tutti gli indirizzi insieme. Contano solo i file di un invio che ha superato ogni altro controllo, subito prima di essere salvati. Oltre il limite, un invio con file viene rifiutato con "Questo modulo sta ricevendo troppi file in questo momento. Riprova più tardi." finché la finestra non finisce; un invio senza file passa comunque.

Ogni limite risponde `429` con un'intestazione `Retry-After`, in secondi, e la pagina dice al mittente quando riprovare. Le finestre sono fisse, non scorrevoli. Ogni limite per indirizzo conta anche insieme gli indirizzi di uno stesso /64 IPv6, con dieci volte il suo numero. Se il limitatore di frequenza non è raggiungibile, gli invii vengono rifiutati invece di essere lasciati passare senza conteggio: l'API risponde `503`, e il mittente vede "Al momento non è possibile accettare invii. Riprova tra qualche minuto."

In un'installazione self-hosted, queste variabili d'ambiente dell'app OneUptime cambiano i limiti:

| Variabile | Predefinito | Cosa imposta |
| --- | --- | --- |
| `FORM_RATE_LIMIT_WINDOW_SECONDS` | `60` | La finestra per l'apertura dei moduli, in secondi. |
| `FORM_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW` | `120` | Quante volte un indirizzo può aprire un modulo per finestra. |
| `FORM_RATE_LIMIT_PER_IP_PER_WINDOW` | `600` | Quante volte un indirizzo può aprire moduli per finestra, su tutti i moduli. |
| `FORM_SUBMIT_RATE_LIMIT_WINDOW_SECONDS` | `900` | La finestra per i limiti di invio per indirizzo, in secondi. |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_AND_IP_PER_WINDOW` | `10` | Invii a un modulo da un indirizzo per finestra. |
| `FORM_SUBMIT_RATE_LIMIT_PER_IP_PER_WINDOW` | `30` | Invii da un indirizzo per finestra, su tutti i moduli. |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_WINDOW_SECONDS` | `3600` | La finestra per il limite per modulo, in secondi. |
| `FORM_SUBMIT_RATE_LIMIT_PER_FORM_PER_WINDOW` | `60` | Record che un modulo può creare per finestra, da tutti gli indirizzi insieme. |
| `FORM_SUBMIT_FILE_RATE_LIMIT_WINDOW_SECONDS` | `3600` | La finestra del limite di file per modulo, in secondi. |
| `FORM_SUBMIT_FILE_RATE_LIMIT_MEGABYTES_PER_FORM_PER_WINDOW` | `200` | Megabyte di file che un modulo può ricevere per finestra, da tutti gli indirizzi insieme. |

Ogni variabile legge anche il suo vecchio nome, con `INCIDENT_FORM_` davanti invece di `FORM_` — come `INCIDENT_FORM_SUBMIT_RATE_LIMIT_PER_FORM_PER_WINDOW` —, quindi un'installazione che aveva regolato i moduli di incidente mantiene i suoi limiti; il nuovo nome prevale quando sono impostati entrambi. Su Docker Compose, impostale in `config.env` ed esegui di nuovo `npm start`. I valori del chart Helm non le trasmettono: aggiungile tu all'ambiente del container `app`, con `app.extraEnv` o con l'`extraEnv` dell'intero chart. `TRUSTED_PROXY_HOPS` decide quale indirizzo contano i limiti per indirizzo.

### Captcha

Quando la tua istanza OneUptime ha hCaptcha attivo, il modulo mostra un captcha, e un invio che non lo ha superato viene rifiutato. Non esiste un'impostazione per modulo. Un'installazione self-hosted attiva il captcha con `CAPTCHA_ENABLED`, `CAPTCHA_SITE_KEY` e `CAPTCHA_SECRET_KEY` — le stesse impostazioni che proteggono la registrazione. Senza di esso, i limiti di frequenza e la lista IP consentiti reggono il carico.

### Scansione antimalware

Un'installazione self-hosted può far analizzare con ClamAV ogni file inviato prima di salvarlo: i file di un modulo e quelli che le persone caricano dopo l'accesso o con una chiave API. Imposta `CLAMAV_HOST` (e `CLAMAV_PORT`, `3310` per impostazione predefinita) sull'indirizzo di un demone ClamAV. Con Docker Compose, `COMPOSE_PROFILES=clamav` e `CLAMAV_HOST=clamav` in `config.env` avviano il ClamAV incluso in OneUptime; con Helm, attiva `clamav.enabled`. Un file segnalato da ClamAV viene rifiutato, indicandone il nome, e nulla dell'invio viene salvato. Finché ClamAV non risponde, ogni file viene rifiutato con "Al momento non è possibile controllare i file per i virus, quindi non sono stati accettati. Riprova tra qualche minuto." (503), così nessun file viene salvato senza controllo. Senza `CLAMAV_HOST` i file non vengono analizzati, come prima.

Il ClamAV incluso in OneUptime scarica le sue firme da `database.clamav.net` all'avvio e le tiene aggiornate: una connessione verso l'esterno della tua rete. In una rete senza accesso a Internet, imposta `clamav.privateMirror` (`CLAMAV_PRIVATE_MIRROR` su Docker Compose) per scaricarle da un mirror interno di firme CVD (con `ssl.trustedCaBundle` o `TRUSTED_CA_CERTIFICATES_FILE` per i mirror HTTPS con una CA interna), imposta `clamav.disableFreshclam: true` (`CLAMAV_DISABLE_FRESHCLAM=true`) con le firme precaricate in `clamav.existingSignaturesPvc`, oppure imposta `CLAMAV_HOST` (`clamav.host` nel chart Helm) sull'indirizzo di un tuo demone ClamAV: vedi [Installazione air-gapped](/docs/installation/air-gapped#cosa-si-collega-ancora-allesterno).

## Risoluzione dei problemi

:::details Il link dice che il modulo non è disponibile
"Questo modulo non è disponibile. Potrebbe essere stato disattivato oppure il link potrebbe non essere più valido." La pagina dà la stessa risposta qualunque sia il motivo, così non dice mai a uno sconosciuto se un modulo esiste:

- **Accetta invii** è disattivato nella pagina **Condividi**.
- Il link è stato sostituito con **Reimposta link**. Condividi quello nuovo.
- Il modulo è stato eliminato.
- Su OneUptime Cloud, il progetto è sotto il piano **Growth**, o il suo abbonamento non è pagato.
- Il link è stato troncato quando è stato copiato.
:::

:::details Il dominio del modulo non mostra il modulo
Apri la pagina **Domini personalizzati** del modulo e leggi la colonna **Stato** del dominio: finché il suo record non è verificato e il suo certificato non è pronto, un browser mostra un avviso sul certificato, o niente del tutto. Un dominio che non è più nella pagina, perché è stato eliminato lui o il suo modulo, mostra una pagina non trovata, e uno il cui dominio principale non è più verificato mostra il messaggio di non disponibilità. Su un'installazione self-hosted, controlla che il record punti al tuo server OneUptime e che il server risponda sulle porte 80 e 443.
:::

:::details Il modulo può essere aperto solo da una rete consentita
"Questo modulo può essere aperto solo da una rete consentita." L'indirizzo del mittente non è nella **Lista IP consentiti** del modulo: aggiungi la sua rete, oppure svuota l'elenco. In un'installazione self-hosted dietro un proxy o un bilanciatore di carico, controlla `TRUSTED_PROXY_HOPS` — quando è troppo basso, OneUptime vede l'indirizzo del tuo proxy invece di quello del mittente. La pagina dice lo stesso quando il modulo è stato aperto a un indirizzo diverso da quello del tuo OneUptime: apri il link esattamente come lo mostra la scheda **Link di condivisione**.
:::

:::details Troppi invii
"Troppe segnalazioni dalla tua rete. Attendi qualche minuto e riprova." Tutti quelli dietro uno stesso indirizzo condividono i limiti per indirizzo, il che conta durante un'interruzione grave, quando molte persone segnalano nello stesso momento. La pagina dice quando riprovare. "Questo modulo sta ricevendo troppi invii in questo momento. Riprova più tardi." è invece la quota per modulo: non dipende dalla rete del mittente, e le segnalazioni vengono di nuovo accettate quando la finestra termina. Se gli invii non sono genuini perché il link è arrivato più lontano del dovuto, **Reimposta link** blocca subito il vecchio link.
:::

:::details Gli invii non possono essere accettati in questo momento
"Al momento non è possibile accettare invii. Riprova tra qualche minuto." Il limitatore di frequenza non era raggiungibile, quindi gli invii vengono rifiutati invece di essere lasciati passare senza conteggio. Aprire il modulo funziona ancora. In un'installazione self-hosted, controlla che Valkey, la cache in cui conta il limitatore di frequenza, sia attivo e raggiungibile dall'app OneUptime.
:::

:::details Questo modulo non può creare un incidente perché non ha una gravità
Il modulo non chiede una gravità, le sue impostazioni non ne indicano nessuna — o quella indicata è stata eliminata — e nemmeno il suo modello di incidente ne imposta una. Scegli una gravità nella pagina **All'invio** del modulo. Vedi [Senza gravità, niente incidente](/docs/forms/on-submit#come-un-invio-diventa-un-incidente).
:::

:::details Questo modulo non può creare un avviso perché non ha una gravità
Il modulo di avvisi non chiede una gravità, e le sue impostazioni non ne indicano nessuna — o quella indicata è stata eliminata. Scegli una gravità nella pagina **All'invio** del modulo. Vedi [Come un invio diventa un avviso](/docs/forms/on-submit#come-un-invio-diventa-un-avviso).
:::

:::details Un invio viene rifiutato
Il messaggio dice cosa non va: manca una risposta obbligatoria o contiene solo spazi, una risposta è troppo lunga o non si adatta alla sua domanda, l'indirizzo email non è un solo indirizzo normale, oppure una finestra di manutenzione finisce prima di iniziare. "Verifica captcha non riuscita. Riprova." significa che il captcha non è stato superato, o è scaduto: risolvilo di nuovo. In un'installazione self-hosted in cui ogni invio non supera il captcha, controlla che `CAPTCHA_SITE_KEY` e `CAPTCHA_SECRET_KEY` siano entrambi impostati.
:::

:::details Una domanda non è nel modulo
L'editor segnala le domande che lascia fuori dal modulo pubblico — un campo personalizzato che è stato eliminato, per esempio —, e **Anteprima** dice quando ne omette una. Vedi [Quando l'editor segnala una domanda](/docs/forms/building#quando-leditor-segnala-una-domanda). Una domanda con il badge **Nascosto** è lasciata fuori di proposito: solo i modelli vi rispondono. Vedi [Domande nascoste](/docs/forms/building#domande-nascoste). Una domanda può anche essere nel modulo per un modello e fuori per un altro: ogni modello può nascondere una domanda, o chiederne una che il modulo nasconde. Apri **Modifica** del modello e controlla le sue **Domande**. Vedi [Come un modello chiede ogni domanda](/docs/forms/building#come-un-modello-chiede-ogni-domanda).
:::

:::details Un modello non compila una domanda
La risposta di un modello viene usata solo finché si adatta ancora alla sua domanda: un'opzione che la domanda offre ancora, un record che il modulo offre ancora, un testo non troppo lungo. Modifica il modello, rispondi di nuovo alla domanda e salvalo. Vedi [Modelli](/docs/forms/building#modelli).
:::

:::details L'incidente o l'evento non è sulla pagina di stato
È così di proposito: gli incidenti di un modulo vengono dichiarati nascosti, e gli eventi di manutenzione restano nascosti a meno che le impostazioni di **Pubblicazione** del modulo non dicano altrimenti. Vedi [Cosa crea un invio](/docs/forms/on-submit).
:::

:::details Nessuno è stato chiamato
L'incidente di un modulo esegue le policy di reperibilità indicate dalle sue impostazioni, o dal suo modello quando quelle non ne indicano, e ciò che aggiungono le tue regole di reperibilità, come qualsiasi altro incidente; l'avviso di un modulo, le policy indicate dalle sue impostazioni e ciò che aggiungono le tue regole di reperibilità degli avvisi. Senza nessuna di queste, nessuno viene chiamato. Un avviso che parte in uno stato successivo, come **Riconosciuto**, non chiama nessuno, di proposito. Aggiungi una policy di reperibilità nella pagina **All'invio** del modulo, oppure scrivi una regola di reperibilità che corrisponda ai suoi incidenti o avvisi — per un'etichetta che il modulo aggiunge sempre, per esempio.
:::

## Passaggi successivi

:::cards
- [Panoramica dei moduli](/docs/forms/index): A cosa servono i moduli, i permessi e l'API.
- [Creare un modulo](/docs/forms/building): Le domande, le domande nascoste e i modelli.
- [Cosa crea un invio](/docs/forms/on-submit): L'incidente o l'evento che crea ogni invio.
- [Seguire un invio](/docs/forms/follow-ups): Chi invia segue la propria richiesta, scrive al tuo team e aggiunge altre persone.
:::
