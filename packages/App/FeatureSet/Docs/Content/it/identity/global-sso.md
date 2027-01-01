# SSO globale

L'SSO globale permette a un **amministratore dell'istanza** OneUptime (master admin) di configurare **una sola volta**, a livello di istanza, un provider di identità SAML 2.0 o OpenID Connect (OIDC) e di collegarlo a qualsiasi progetto del server. Invece di far configurare a ogni Proprietario del progetto il proprio provider di identità, un amministratore principale ne configura uno che serve l'intera istanza.

> [!NOTE]
> L'SSO globale, incluso l'interruttore "Require SSO to Sign In" valido per tutta l'istanza, fa parte di ogni edizione di OneUptime: ogni istanza self-hosted lo ha, Community Edition compresa, e non richiede licenza. È amministrazione dell'istanza, quindi non si applica a OneUptime Cloud. Consulta [Edizione Enterprise](/docs/self-hosted/enterprise) per vedere cosa include ogni edizione.

:::cards
- [Configurare un provider](#configurare-lsso-globale): Crearlo, dare gli URL di OneUptime al tuo provider di identità e provarlo.
- [Come accedono gli utenti](#come-accedono-gli-utenti): Solo i membri esistenti, o i nuovi arrivati aggiunti ai progetti che colleghi.
- [Imporre l'SSO](#imporre-lsso): Richiedere l'SSO per un progetto, o per l'intera istanza e la sua pagina di accesso.
- [Disattivare un provider](#disattivare-o-eliminare-un-provider): Che cosa termina e quali modifiche OneUptime rifiuta.
:::

## SSO globale e SSO di progetto

|                       | SSO di progetto                                        | SSO globale                                            |
| --------------------- | ------------------------------------------------------ | ------------------------------------------------------ |
| Configurato da        | Proprietario del progetto o Amministratore del progetto (Impostazioni del progetto) | Amministratore principale dell'istanza (Admin Dashboard) |
| Ambito                | Un singolo progetto                                    | L'intera istanza, collegabile a qualsiasi progetto     |
| Risultato dell'accesso | Accesso a quel solo progetto                          | Accesso a ogni progetto che l'utente può raggiungere   |

Per il provider proprio di un singolo progetto, vedi [SSO](/docs/identity/sso).

## Configurare l'SSO globale

:::steps
### Aprire l'elenco dei provider

Accedi come amministratore principale e scegli **Pannello amministratore** nel menu utente. Poi vai a **Impostazioni** > **Single sign-on**. La pagina elenca i provider SAML dell'istanza, poi i suoi provider OpenID Connect, e termina con la scheda **Richiedi l'SSO**.

### Creare il provider

:::tabs
@tab SAML
- Fai clic su **Aggiungi provider SAML**.
- Inserisci un **Nome**, l'**URL di accesso** e l'**Emittente** del tuo provider di identità, e incolla il **Certificato pubblico**. Tutto il resto è già compilato sotto **Altri campi**: il **Metodo di firma** (`RSA-SHA256`), il **Metodo di digest** (`SHA256`) e una descrizione (`Sign in with` seguito dal nome). I due metodi sono solo un'annotazione per te: ogni risposta indica come è firmata e OneUptime la verifica con il certificato. Il salvataggio apre la pagina del provider.
@tab OpenID Connect
- Fai clic su **Aggiungi provider OIDC**.
- Inserisci un **Nome**, l'**URL dell'emittente**, il **Client ID** e il **Client Secret** dell'app che hai registrato nel tuo IdP. Funziona anche incollare l'URL di discovery dell'IdP in **URL dell'emittente**. Tutto il resto è già compilato sotto **Altri campi**: l'**URL di discovery** (l'emittente seguito da `/.well-known/openid-configuration`), gli **Ambiti** (`openid email profile`), i nomi delle attestazioni `email` e `name`, e una descrizione (`Sign in with` seguito dal nome). Modificali solo se il tuo IdP lo richiede. Il salvataggio apre la pagina del provider.
:::

### Copiare gli URL di OneUptime nel provider di identità

:::tabs
@tab SAML
Nella pagina del provider, la scheda **URL del provider di identità (SAML)** mostra l'**ACS URL (Assertion Consumer Service / Reply URL)** e l'**Issuer (Entity ID)**. Incollali entrambi nel tuo provider di identità (Okta, Microsoft Entra ID, OneLogin, JumpCloud e altri).
@tab OpenID Connect
Nella pagina del provider, la scheda **URL del provider di identità** mostra la **Redirect URI (Callback URL)**. Aggiungila agli URI di reindirizzamento consentiti del tuo provider di identità.
:::

### Attivare il provider

Un nuovo provider parte disattivato. Fai clic su **Modifica configurazione** nella pagina del provider e attiva **Abilitato**.

Attivare un provider globale lo aggiunge solo alle opzioni di single sign-on della pagina di accesso: non impone mai l'SSO né esclude qualcuno, quindi puoi attivarlo, provarlo e disattivarlo di nuovo senza rischi se serve. Finché l'intera istanza richiede l'SSO, però, la pagina di accesso offre solo i provider attivi: prova un provider prima di richiedere l'SSO.

### Provare il provider

Usa il link della scheda **Prova questo provider SSO** (**Prova questo provider OIDC** per OpenID Connect) per eseguire un accesso completo tramite il tuo provider di identità. **Prova accesso** nella riga del provider su **Single sign-on** avvia lo stesso accesso in una nuova scheda del browser. Non devi collegare prima alcun progetto: la prova ti fa accedere ai progetti di cui fai già parte. Perché il link funzioni, il provider deve essere attivo.
:::

## Come accedono gli utenti

Il comportamento di un provider globale dipende dal fatto che tu gli colleghi dei progetti:

```mermaid title="Che cosa fa un provider globale all'accesso"
flowchart TB
    S["Qualcuno accede"] --> A{"Progetti collegati?"}
    A -->|"No"| K{"Ha un account?"}
    K -->|"No"| R["Rifiutato:<br/>invitalo prima"]
    K -->|"Sì"| E["Accesso ai<br/>suoi progetti"]
    A -->|"Sì"| D{"Nuovo, con la<br/>registrazione<br/>disattivata?"}
    D -->|"Sì"| R
    D -->|"No"| P["Aggiunto ai<br/>progetti collegati<br/>in cui non è ancora"]
    P --> E
```

- **Nessun progetto collegato (tutti i progetti / prima l'invito):** gli utenti possono accedere con il provider e raggiungere **qualsiasi progetto di cui sono già membri**. I nuovi utenti **non** vengono creati automaticamente: un utente deve prima essere invitato in un progetto. Usalo per un SSO aziendale quando le appartenenze vengono gestite altrove.

- **Progetti collegati (provisioning automatico):** Apri il provider e usa la tabella **Progetti collegati** per collegare uno o più progetti, ciascuno con un insieme di team predefiniti. Gli utenti che accedono vengono **provisionati automaticamente** in quei progetti e aggiunti ai team predefiniti: chi è nuovo al primo accesso, e chi ha già un account, per esempio uno che hai creato a mano, a quello successivo. Un progetto che colleghi parte dal suo team dei membri; scegli altri team se i nuovi arrivati devono partire con un accesso diverso. Un progetto collegato senza team non aggiunge nessuno. Aggiungi un progetto + team alla volta per costruire l'elenco; per modificare un collegamento, eliminalo e aggiungilo di nuovo.

Chi è già membro di un progetto collegato mantiene i team che ha lì.

Due domande del provider cambiano questo comportamento, raccolte sotto **Altri campi**. Ognuna parte dalla prima risposta:

| Domanda | Risposte |
| --- | --- |
| **Persone senza account** | **Ne ricevono uno al primo accesso**: entrano nei progetti collegati; se non ce n'è nessuno collegato, devono prima essere invitate. **Devono prima essere invitate**: le persone devono essere invitate in un progetto prima di poter accedere con questo provider, anche se ci sono progetti collegati. |
| **Dove questo accesso vale come SSO** | **Ogni progetto**: i progetti che richiedono l'SSO accettano un accesso con questo provider. **Solo i progetti collegati**: accedere con questo provider soddisfa l'obbligo di SSO solo nei progetti collegati a esso, quindi chi ha già eseguito l'accesso può perdere l'accesso ad altri progetti. |

Con **Ogni progetto**, accedere con il provider soddisfa l'obbligo di SSO in ogni progetto di cui la persona fa parte, e i progetti collegati decidono solo dove vengono aggiunti i nuovi arrivati: nessuna delle due risposte aggiunge qualcuno a un progetto. Finché non è collegato nessun progetto con dei team, la pagina del provider indica sotto **Persone senza account** che nessuna nuova persona può ancora accedere.

## Indirizzi email che il tuo provider di identità non ha verificato

Un provider OpenID Connect globale trova l'account a cui fa accedere tramite l'indirizzo email che invia, come il provider di un progetto, e gli account degli amministratori principali vengono trovati allo stesso modo. Per questo non fa accedere nessuno con un indirizzo che il provider dice di non aver verificato, con un claim `email_verified` uguale a `false` o a qualcosa che non è né true né false. Altrimenti qualcuno potrebbe mettere l'indirizzo di un amministratore principale sul proprio account presso il provider e accedere all'intera istanza al suo posto. Un provider che invia `email_verified` come `true`, o non lo invia, come Microsoft Entra ID, fa accedere le persone come prima.

Tramite authentik 2025.10 e versioni successive nessuno accede finché non modifichi la sua mappatura di ambito `email`, e tramite Keycloak nessuno di cui non abbia verificato l'indirizzo. Cosa cambiare lì, cosa continua ad accedere e cosa vede la persona sono nella pagina [SSO](/docs/identity/sso#indirizzi-email-che-il-tuo-provider-di-identità-non-ha-verificato). Gli amministratori principali con una password possono accedere con quella nel frattempo, su `/accounts/admin-login` finché l'intera istanza richiede l'SSO.

## Uscire anche dal provider di identità

Uscire da OneUptime lascia la persona connessa al provider di identità, quindi su un computer condiviso la persona successiva che accede con quel provider entra al posto di chi se n'è andato. Su un provider SAML o OpenID Connect, fai clic su **Modifica configurazione** e attiva **Esci anche dal provider di identità** in **Altri campi**: l'uscita da OneUptime chiude allora anche la sessione presso il provider, e il provider rimanda il browser a OneUptime. È disattivato per impostazione predefinita, perché su un portatile personale farebbe uscire la persona anche da ogni altra app che usa il provider.

:::tabs
@tab SAML
Inserisci l'URL di uscita del tuo provider di identità come **URL di uscita**, in **Altri campi**: senza di esso l'opzione non si può attivare. Poi fornisci al tuo provider di identità la **Single Logout URL** mostrata dalla scheda **URL del provider di identità (SAML)** e il certificato con cui OneUptime firma le sue richieste di uscita, da **Scarica il certificato di firma** nella stessa scheda. Quando la persona esce dal provider di identità, o da un'altra app che lo usa, un provider di identità che invia richieste di uscita alle sue app la fa uscire anche da OneUptime.
@tab OpenID Connect
Registra presso il tuo provider l'URI di reindirizzamento dopo l'uscita mostrato dalla scheda **URL del provider di identità**, come post-logout redirect URI consentito. Un provider il cui documento di discovery non nomina alcun `end_session_endpoint`, come Google, non può attivarla.
:::

Dove Okta, Microsoft Entra ID, Auth0 e Keycloak tengono queste impostazioni è spiegato nella pagina [SSO](/docs/identity/sso).

## Accedere di nuovo per confermare che sei tu

Chi accede solo tramite un provider globale conferma che è lui con **Accedi di nuovo** prima di cambiare il modo in cui accede o di eliminare il proprio account: OneUptime lo rimanda al provider con `ForceAuthn="true"` per SAML, oppure `prompt=login` e `max_age=0` per OpenID Connect (solo `prompt=login` per Microsoft Entra ID), e lo conta solo quando il provider dice, in `AuthnInstant` o `auth_time`, che ha effettuato l'accesso in quel momento o dopo. Aggiungere, cambiare o eliminare un provider globale ti chiede prima di [confermare che sei tu](/docs/introduction/your-account#confermare-che-sei-tu).

Cosa impostare in Okta, Microsoft Entra ID, Keycloak e Google Workspace è spiegato nella pagina [SSO](/docs/identity/sso#accedere-di-nuovo-per-confermare-che-sei-tu).

## Imporre l'SSO

Configurare un provider globale non obbliga nessuno a usarlo; l'accesso con password continua a funzionare. Su un server che non può inviare email, però, il primo accesso di una persona con il provider rimuove la password, le passkey, l'autenticazione a due fattori e i client MCP collegati del suo account e lo disconnette ovunque altrove, perché potrebbe averli configurati qualcun altro. Lo stesso vale per un account creato dall'SSO di un progetto. Per richiedere l'SSO, attiva l'obbligo per un progetto o per l'intera istanza:

- **Per progetto:** un progetto può richiedere l'SSO e, facoltativamente, un provider *specifico* (di progetto o globale). Se è attivo anche **Gestisci l'accesso con l'SSO**, le persone i cui progetti gestiscono tutti l'accesso in questo modo non ottengono in OneUptime password, passkey né autenticazione a due fattori. Vedi [Richiedere l'SSO per il progetto](/docs/identity/sso#richiedere-lsso-per-il-progetto).
- **Per tutta l'istanza:** la scheda **Richiedi l'SSO** in fondo a **Admin** > **Impostazioni** > **Single sign-on** ha un interruttore **Richiedi l'SSO per l'accesso** che impone l'SSO a ogni utente dell'istanza. Chiede conferma prima di attivarsi e salva non appena confermi. Gli amministratori principali restano esenti, così non possono rimanere esclusi. Su un server che non può inviare email, chi è diventato amministratore principale dopo essersi registrato dovrebbe impostare una nuova password dopo il primo accesso con il provider, che rimuove quella che aveva.

Finché l'intera istanza richiede l'SSO:

- La pagina di accesso offre solo l'SSO: un pulsante per ogni provider globale attivo, e nessuna password, passkey, link inviato via e-mail, accesso con Google o Microsoft, o registrazione. Mantiene la ricerca per email, che trova il provider proprio di un progetto, solo finché qualche progetto ne ha uno.
- OneUptime rifiuta una password, una passkey, un link inviato via e-mail, un accesso con Google o Microsoft e una registrazione con "This server requires single sign-on (SSO). Sign in with SSO instead." Solo la password o la passkey di un amministratore principale lo fanno ancora accedere. Le persone ottengono l'account accedendo con l'SSO o tramite un invito.
- Chi non è amministratore principale non può impostare password, passkey, chiavi di sicurezza, app di autenticazione, codici di backup né l'autenticazione a due fattori, e il ripristino della password non gli invia alcun link. Il suo **Profilo utente** non ha la sezione **Sicurezza**, e la sua **Panoramica** indica i provider con cui accede. Quello che aveva configurato prima resta salvato ma inutilizzato, finché l'obbligo non viene disattivato.
- La scheda **Richiedi l'SSO** indica quante di queste persone hanno ancora salvati una password o l'autenticazione a due fattori, che le farebbero accedere di nuovo se l'SSO smettesse di essere richiesto. **Cancella impostazioni di accesso** elimina le loro password, passkey, chiavi di sicurezza, app di autenticazione e codici di backup, disattiva l'autenticazione a due fattori e termina le sessioni in cui hanno effettuato l'accesso senza SSO, dopo aver chiesto conferma. Non si può annullare, gli amministratori principali mantengono le proprie, i progetti di ciascuna persona lo registrano nei loro log di audit, e ogni persona riceve un'email con ciò che è stato rimosso e come accede ora. Cancellare ti chiede prima di [confermare che sei tu](/docs/introduction/your-account#confermare-che-sei-tu).
- Nella pagina **Autenticazione** di una persona in **Utenti**, **Cancella impostazioni di accesso** fa lo stesso per quella sola persona, e **Imposta password** e **Invia link di reimpostazione** avvisano che una password non la farà accedere. Lì non puoi cancellare le tue, e cancellare quelle di un altro amministratore principale ti chiede di confermare che lo è.
- Chi ha già effettuato l'accesso con una password accede con l'SSO per aprire un progetto. Arriva alla pagina di single sign-on del progetto, che offre i provider propri del progetto e i provider globali che vi fanno accedere. La scheda **Richiedi l'SSO** indica quante persone hanno ancora un accesso senza SSO, e **Disconnettile** termina le loro sessioni su ogni dispositivo in un colpo solo. Gli amministratori principali restano connessi.
- Gli amministratori principali accedono con la loro password su `/accounts/admin-login`, un indirizzo a cui la pagina di accesso non rimanda. La scheda **Richiedi l'SSO** mostra l'indirizzo completo sotto l'interruttore, come **Accesso amministratori principali**: conservalo, per disattivare l'obbligo se il tuo provider di identità smette di funzionare.

Attivare **Richiedi l'SSO per l'accesso** richiede un provider SSO che faccia accedere le persone, così nessuno resta escluso:

- Per l'intera istanza, ogni progetto che non richiede l'SSO di per sé ne ha bisogno di uno: uno dei suoi provider SAML o OIDC attivo, oppure un provider globale attivo che faccia accedere le persone a quel progetto. Finché un progetto non ne ha, l'attivazione viene rifiutata e il messaggio indica i progetti (o, se sono molti, i primi e quanti sono). Attiva prima un provider globale, o un provider in quei progetti. Un progetto che richiede un provider specifico ha bisogno proprio di quello: finché è disattivato, eliminato o non fa accedere le persone al progetto, il messaggio indica quel progetto a parte; attiva prima quel provider o richiedine un altro lì.
- Per un progetto, viene chiesto lo stesso a quel progetto, e al provider che richiede se ne richiede uno.
- Un salvataggio che invia **Richiedi l'SSO per l'accesso** attivo quando lo è già — insieme ad altre impostazioni o dall'API — viene verificato allo stesso modo, per l'istanza come per un progetto, così come uno che indica il provider già richiesto da un progetto.
- Per un nuovo progetto, che non ha ancora un provider proprio: finché l'istanza richiede l'SSO, creare un progetto richiede un provider globale attivo che faccia accedere le persone a ogni progetto, altrimenti nessuno, nemmeno chi lo crea, potrebbe aprirlo. Senza di esso la creazione di un progetto viene rifiutata, e il messaggio chiede a un amministratore del server di attivarne uno. Gli amministratori principali possono comunque creare progetti. Un progetto creato con **Richiedi l'SSO per l'accesso** già attivo richiede lo stesso, chiunque lo crei.

La disattivazione non viene mai rifiutata.

## Disattivare o eliminare un provider

Disattivare un provider globale, eliminarlo o limitarlo ai suoi progetti collegati chiude gli accessi che ha concesso dove non fa più accedere nessuno. Dove l'SSO è richiesto, chi ha eseguito l'accesso con esso deve accedere di nuovo con l'SSO alla richiesta successiva, le pagine che ha aperte smettono subito di ricevere gli aggiornamenti in tempo reale, e un client MCP che qualcuno ha collegato dopo aver eseguito l'accesso con esso smette di funzionare nel progetto.

Riattivare il provider non ripristina quegli accessi: le persone accedono di nuovo con esso. Un provider che era già disattivato quando hai eseguito l'aggiornamento conta come disattivato al momento dell'aggiornamento.

Un nuovo certificato o client secret, altri URL o un nuovo nome lasciano tutti con l'accesso eseguito.

### Ogni progetto che richiede l'SSO mantiene un modo per entrare

Un progetto che richiede l'SSO, di per sé o perché lo richiede l'intera istanza, mantiene sempre un provider con cui le persone possono accedervi. Per questo queste modifiche vengono rifiutate finché lascerebbero un progetto del genere senza alcun provider, o gli toglierebbero il provider che richiede:

- disattivare un provider globale, eliminarlo o limitarlo ai suoi progetti collegati;
- per un provider limitato ai suoi progetti collegati: collegare il suo primo progetto (fino ad allora fa accedere le persone a ogni progetto), disattivare un collegamento, spostarlo in un altro progetto o provider, o rimuoverlo.

Il messaggio indica i progetti, oppure i primi e quanti sono. Attiva prima un altro provider per loro, uno dei loro o uno globale, oppure disattiva lì **Richiedi l'SSO per l'accesso**. Un progetto che richiede proprio questo provider viene indicato a parte: richiedi prima un altro provider lì o disattiva **Richiedi l'SSO per l'accesso**.

Le modifiche che permettono a un provider di far accedere più persone — attivarlo o attivare un collegamento, togliere la limitazione — non vengono mai rifiutate. Raggiungono subito tutti i server applicativi, come la disattivazione di **Richiedi l'SSO per l'accesso**: le persone possono accedere con il provider subito. Solo se nello stesso istante viene salvata un'altra modifica allo stesso provider un server applicativo può impiegare fino a un minuto per allinearsi.

Due modifiche su chi può accedere vengono verificate una dopo l'altra. Se nello stesso momento ne viene salvata un'altra e richiede più tempo del solito — l'attivazione di **Richiedi l'SSO per l'accesso** per l'intera istanza legge ogni progetto —, una modifica viene rifiutata con "Another change to who can sign in with SSO is being saved. Try again in a moment.": salvala di nuovo. Anche un progetto creato in quel momento attende la modifica, e se attende troppo viene rifiutato con "The server's SSO settings are being changed. Create the project again in a moment."

## Risoluzione dei problemi

:::details "You must be invited to a project on this OneUptime instance before you can sign in with SSO"
La persona non ha ancora un account OneUptime e il provider non ne crea: o non ha nessun progetto collegato con dei team, o **Persone senza account** è impostato su **Devono prima essere invitate**. Invitala in un progetto o collega al provider un progetto, con i team in cui entra. Il log del server indica di quale dei due casi si tratta, senza nominare la persona.
:::

:::details "This SSO provider does not grant access to any project you are a member of"
**Dove questo accesso vale come SSO** è impostato su **Solo i progetti collegati** e la persona non è membro di nessun progetto collegato al provider. Collega uno dei suoi progetti o aggiungila a un progetto collegato.
:::

:::details "You are not a member of any project on this OneUptime instance"
La persona ha un account ma non appartiene a nessun progetto, e il provider non ha dove aggiungerla. Invitala in un progetto o collega al provider un progetto con team predefiniti.
:::

:::details "Issuer URL does not match"
Per un provider SAML, l'emittente nella risposta del tuo provider di identità non è l'**Emittente** salvato sul provider. Copialo di nuovo dal tuo provider di identità; i due devono coincidere esattamente.
:::

:::details "SAML Audience does not match"
Per un provider SAML, la risposta è stata creata per un'altra applicazione: la sua audience non è l'**Issuer (Entity ID)** del provider. Nel tuo provider di identità, imposta l'entity ID dell'applicazione sull'**Issuer (Entity ID)** mostrato nella pagina del provider. "SAML Recipient does not match" e "SAML Destination does not match" significano lo stesso per la sua reply URL: impostala sull'**ACS URL (Assertion Consumer Service / Reply URL)**.
:::

:::details "SAML response was already used"
Ogni risposta del tuo provider di identità fa accedere una sola volta, e solo nei minuti successivi alla sua emissione: dopo viene rifiutata con "SAML response has expired". Accedi di nuovo. Se le risposte continuano a scadere, controlla gli orologi di questo server e del tuo provider di identità.
:::

:::details "Your identity provider did not confirm your email address."
Il provider OpenID Connect ha inviato `email_verified` come `false`, o come qualcosa che non è né true né false, quindi OneUptime non ha fatto accedere nessuno, nemmeno un amministratore principale. Fai verificare l'indirizzo presso il tuo provider di identità, o segnalo lì come verificato, e accedi di nuovo. Vedi [Indirizzi email che il tuo provider di identità non ha verificato](#indirizzi-email-che-il-tuo-provider-di-identità-non-ha-verificato).
:::

:::details "This server requires single sign-on (SSO). Sign in with SSO instead."
L'intera istanza richiede l'SSO, e questo era un accesso con password, passkey, un link inviato via e-mail, Google o Microsoft, oppure una registrazione. Accedi invece con uno dei pulsanti SSO della pagina di accesso. Un amministratore principale accede con la sua password su `/accounts/admin-login`; per permettere di nuovo a tutti l'accesso con password, disattiva **Richiedi l'SSO per l'accesso** su **Single sign-on**.
:::

## Passaggi successivi

:::cards
- [SSO](/docs/identity/sso): Configurare il provider SAML o OIDC proprio di un progetto.
- [SCIM](/docs/identity/scim): Lascia che il tuo provider di identità aggiunga e rimuova persone automaticamente.
- [Utenti, team e autorizzazioni](/docs/permissions/index): Che cosa permettono di fare i team in cui entrano i nuovi arrivati.
- [Aiuto e supporto](/docs/self-hosted/help-and-support): Dire a chi ha bisogno di un invito a chi chiederlo.
:::
