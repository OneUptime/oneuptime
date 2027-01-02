# Invitare persone

Le persone entrano in un progetto su invito. Inviti l'indirizzo email di qualcuno in un team, la persona accetta e da quel momento il suo team decide che cosa può fare. Questa pagina mostra come invitare le persone, che cosa vedono e come cambiare o togliere il loro accesso in seguito.

:::cards
- [Invitare qualcuno](#invitare-qualcuno): Un indirizzo email e un team.
- [Accettare un invito](#accettare-un-invito): Che cosa vede e fa la persona invitata.
- [Cambiare i team di qualcuno](#cambiare-i-team-di-qualcuno): Dare più accesso, o meno.
- [Rimuovere qualcuno](#rimuovere-qualcuno-dal-progetto): Che cosa porta via l'uscita dal progetto.
:::

## Come funziona un invito

```mermaid title="Da un invito a un membro"
flowchart TB
    invite["Inviti un indirizzo<br/>email in un team"] --> sent["Invito inviato:<br/>ancora nessun accesso"]
    sent --> mail["La persona riceve<br/>un'email: crea un<br/>account o accede"]
    mail --> decide{"Accetta?"}
    decide -->|"Accetta"| member["Membro: valgono i<br/>permessi del team"]
    decide -->|"Rifiuta"| deleted["L'invito<br/>viene eliminato"]
```

- **Il team decide che cosa può fare.** Nessuno ha permessi propri: una persona può fare ciò che consentono i team di cui fa parte. Vedi [Utenti, team e autorizzazioni](/docs/permissions/index).
- **Nulla viene concesso finché non accetta.** Un invito in sospeso compare come **Invito inviato** e non dà accesso al progetto. Su un server self-hosted, un amministratore principale può [far entrare le persone senza invito](#aggiungere-persone-senza-invito).
- **Un'accettazione vale per tutto il progetto.** Accettare un invito accetta tutti gli altri inviti che la persona ha nello stesso progetto. Un membro che aggiungi in seguito a un altro team ci entra subito, senza nulla da accettare.

## Prima di iniziare

- **Un ruolo che può invitare.** Proprietario del progetto, Amministratore del progetto o un ruolo con l'autorizzazione **Invite New Members**. Puoi invitare persone solo in un team di cui hai tu stesso le autorizzazioni, perché un invito dà loro l'accesso del team.
- **Su OneUptime Cloud, spazio nel tuo piano.** Ogni persona del progetto è una postazione sulla sua fattura, dal momento in cui viene invitata. Il piano Free ha spazio per una persona. Vedi [Fatturazione e utilizzo](/docs/configuration/billing#il-tuo-piano-e-le-postazioni).
- **Niente SCIM Push Groups.** Finché il tuo provider di identità gestisce i team del progetto tramite SCIM Push Groups, inviti e rimuovi le persone lì, non in OneUptime.

## Invitare qualcuno

:::steps
### Aprire Utenti

Vai a **Prodotti → Impostazioni → Utenti**. L'elenco **Utenti** mostra tutte le persone del progetto, i loro team e se sono entrate.

### Fare clic su Invita utente

Fai clic su **Invita utente**. Si apre la finestra **Invita nuovo utente**.

### Inserire l'indirizzo email

Scrivi il suo indirizzo in **E-mail**. Mentre scrivi, **E-mail** suggerisce le persone del progetto per nome o indirizzo, e indica chi è **Invitato** e chi è **Già in questo team**: fai clic su una di esse per inserirne l'indirizzo. Su un server self-hosted, a un amministratore principale vengono proposti anche gli altri account del server, contrassegnati con **Non ancora in questo progetto**, e così a chiunque possa invitare persone, una volta che un amministratore principale lo consente nell'Admin Dashboard. Per un indirizzo che scrivi tu, la finestra chiede anche un **Nome**, facoltativo: se questa persona non ha ancora un account OneUptime, verrà creato con questo nome. Finché non accetta, il progetto la mostra con quel nome, o solo con il suo indirizzo, mai con il nome o la foto del suo account. I moduli di invito dell'Admin Dashboard suggeriscono le persone nello stesso modo.

### Scegliere il team

**Team** parte dal team dei membri del progetto: il team che ha Membro del progetto per tutto il progetto, oppure quello chiamato Members. Scegli un altro team per dare più accesso, o meno. **Team** resta vuoto quando il progetto non ha un team del genere, o quando tu stesso non potresti invitarvi nessuno.

### Inviare l'invito

Fai clic su **Invita**. OneUptime invia l'invito per email e apre la pagina della persona. Compare come **Invito inviato** finché non accetta.

Su un server self-hosted che non può ancora inviare email, non parte nessuna email e la persona compare come **Invitato**. Un amministratore principale vede prima **Invia il link di invito**: copia il link, invialo tu stesso alla persona, poi fai clic su **Fatto**. Chiunque altro chiede all'amministratore del server di [configurare l'email](/docs/emails/smtp#aprire-il-modulo). Configurare l'email in seguito non invia gli inviti fatti prima: la persona entra con il suo link di invito, o registrandosi con l'indirizzo invitato.
:::

> [!TIP]
> Invita le persone nel team più ristretto che permetta loro di lavorare. Potrai aggiungerle ad altri team in seguito, e ogni team in cui entrano amplia ciò che possono fare.

## Accettare un invito

L'email di invito nomina il progetto e chi ha invitato la persona. Il suo pulsante è **Create Your Account** per chi non ha ancora un account OneUptime, e **Sign In to OneUptime** per chi ne ha già uno. Quando sarà l'SSO a gestire il suo accesso, perché il progetto gestisce l'accesso delle sue persone con l'SSO e così ogni altro progetto a cui appartiene, o perché l'intero server richiede l'SSO, l'email lo dice invece, e il suo pulsante è **Sign In with SSO**.

**Create Your Account** apre la pagina di registrazione con il suo indirizzo e il nome che hai inserito già compilati, e dice quale progetto l'ha invitata e chi. Registrarsi lì la fa entrare nel progetto, senza altro da accettare. **Sign In with SSO** apre la stessa pagina, che offre il single sign-on al posto di una password: accedere lì con uno dei provider di identità del progetto la fa entrare nel progetto.

Su un server self-hosted che non può ancora inviare email, nessuno riceve un'email: il link di invito che la persona riceve al suo posto apre la stessa pagina di registrazione, o la pagina di accesso per chi ha già un account.

Chi accede, o si registra in un altro modo, accetta in uno di due posti:

| Dove si trova | Che cosa vede | Dove fa clic |
| --- | --- | --- |
| Ancora in nessun progetto | L'invito, sulla pagina in cui arriva dopo l'accesso | **Accept & Join**, oppure **Rifiuta** |
| Già in un altro progetto | L'invito in sospeso sulla campanella in alto a destra, che apre **Inviti al progetto** | **Accetta**, oppure **Rifiuta** |

Accettando entra subito nel progetto, con le autorizzazioni del suo team e la configurazione delle notifiche con cui parte ogni membro: vedi [Con che cosa inizi](/docs/notifications/index#con-cosa-partite). Rifiutare elimina tutti i suoi inviti al progetto, quindi per entrare più tardi ne serve uno nuovo.

## Aggiungere persone senza invito

Su un server self-hosted usato da una sola organizzazione, un amministratore principale può far entrare tutti subito: chi viene aggiunto a un team ne fa parte all'istante, in ogni progetto, senza alcun invito da accettare. È disattivato finché un amministratore principale non lo attiva, e OneUptime Cloud non lo prevede.

:::steps
### Aprire le impostazioni di accesso

Nell'Admin Dashboard, vai in **Impostazioni → Autenticazione**.

### Attivare l'opzione

Attiva **Aggiungi persone ai team senza invito** e fai clic su **Aggiungi senza invito**. OneUptime ti chiede prima di [confermare che sei tu](/docs/introduction/your-account#confermare-che-sei-tu): nessuna chiave API può attivarla.
:::

Da quel momento vale per tutte le persone aggiunte a un team, dal pannello, tramite l'API, con Terraform o con Chiedi all'IA:

- **Entrano subito.** Compaiono come **Membro**, e un'email dice loro a quale progetto sono state aggiunte. Chi viene aggiunto a più team di un progetto entro un'ora riceve una sola email.
- **Non serve ancora un account.** OneUptime ne crea uno per l'indirizzo e gli invia il link per completarlo, anche quando la registrazione è disattivata. Solo chi può leggere le email di quell'indirizzo può usare l'account.
- **Tutto il resto vale ancora.** Puoi aggiungere persone solo a un team di cui hai tu stesso le autorizzazioni, e un progetto che richiede l'SSO lo chiede comunque prima di farle entrare.
- **Gli inviti già inviati restano in attesa.** La persona li accetta come prima. Risultano accettati anche quando la aggiungi a un altro team del progetto.

> [!WARNING]
> Lascia l'opzione disattivata se il server ospita più di un'organizzazione. Altrimenti chiunque possa aggiungere persone a un team potrebbe portare nel proprio progetto qualsiasi account del server senza chiedere al suo titolare. Il progetto vede il nome e la foto di quella persona, e le sue regole di accesso, come l'obbligo dell'SSO, valgono anche per lei.

## Vedere chi è nel progetto

**Utenti** ha una riga per persona:

| Colonna | Che cosa mostra |
| --- | --- |
| **Utente** | Il suo nome e il suo indirizzo email. Finché non accetta, il nome che hai inserito per lei, se c'è. |
| **Team** | Ogni team del progetto di cui fa parte, o in cui è invitata. |
| **Stato** | **Membro** una volta entrata, con il numero degli inviti ad altri team che non ha ancora accettato. **Invito inviato** fino ad allora, **Email non inviata** quando il servizio di posta ha rifiutato la sua ultima email di invito, oppure **Email respinta** quando l'ha rifiutata il suo stesso server di posta. Su un server self-hosted che non può ancora inviare email, invece **Invitato**: l'invito viene creato, ma non parte nessuna email. |

Filtra l'elenco per **Utente**, **Stato** o **Team**. Fai clic su una riga per aprire la pagina della persona:

| Pagina | A che cosa serve |
| --- | --- |
| **Profilo** | Il suo nome, l'indirizzo email, la foto e l'ID utente. |
| **Team** | I team di cui fa parte. Qui aggiungi o rimuovi un team. |
| **Prontezza**, **Metodi di notifica**, **Come contattarmi** | Se può essere chiamata, e come. Visibile ai Proprietari del progetto, agli Amministratori del progetto, alla persona stessa e a chi può leggere le regole di notifica degli altri. Vedi [Prontezza e report](/docs/on-call/readiness). |
| **Campi personalizzati** | I campi personalizzati del progetto per le persone, se ne ha. |
| **Rimuovi dal progetto** | Toglierla dal progetto. |

## Cambiare i team di qualcuno

:::steps
### Aprire la sua pagina Team

In **Utenti**, fai clic sulla persona e poi su **Team**.

### Aggiungerla a un team

Fai clic su **Invita**, scegli il **Team** e fai clic su **Invita** nella finestra. Un membro entra subito nel nuovo team. Chi non è ancora entrato riceve un invito in più, e accettarne uno li accetta entrambi.

Il tuo progetto invia per email a una persona al massimo un invito all'ora. Un invito entro un'ora dall'ultima email, a un altro team o dopo che l'hai rimossa, viene creato, ma nessuna seconda email parte finché la persona non ne accetta o rifiuta uno. **Invia di nuovo l'invito** nel menu della riga della persona in **Utenti** manda comunque un'email.

### Toglierla da un team

Fai clic su **Rimuovi** nella riga del team. Se è l'ultimo team in cui è entrata, rimuoverlo la toglie dal progetto, e la finestra lo dice prima che cambi qualcosa.
:::

Il team Owners mantiene sempre almeno un membro entrato, così un progetto non perde mai il suo ultimo proprietario.

## Rimuovere qualcuno dal progetto

In **Utenti**, apri il menu della riga della persona, **⋯**, e fai clic su **Rimuovi dal progetto**. Oppure apri la persona e scegli **Rimuovi dal progetto** nel suo menu laterale. Per rimuovere più persone insieme, seleziona le loro righe ed elimina la selezione: ognuna viene rimossa nello stesso modo.

Se il tuo ruolo rimuove persone solo da alcuni team, come quelli di cui sei proprietario, **Rimuovi dal progetto** è bloccato per chi è anche in un team da cui non puoi rimuoverlo, e nomina i team che lo tengono nel progetto, quelli che puoi vedere. Rimuovere più persone insieme lo lascia fuori, e lo dice.

Dove il single sign-on o SCIM aggiunge da solo persone al progetto, una persona il cui ultimo team [blocca un'autorizzazione](/docs/permissions/index#concedere-e-bloccare) non può abbandonarlo da sé, perché tornerebbe senza il blocco: deve toglierla dal team qualcuno che ha quell'autorizzazione, come un Proprietario del progetto.

Rimuovere qualcuno lo toglie da ogni team del progetto. Perde subito l'accesso, anche se ha una sessione aperta, viene tolto dalle pianificazioni di reperibilità e dalle regole di escalation e smette di ricevere le notifiche del progetto. Il suo account OneUptime non viene eliminato, e puoi invitarlo di nuovo. [Utenti, team e autorizzazioni](/docs/permissions/index#utenti) elenca tutto ciò che l'uscita da un progetto porta con sé.

## Altri modi per entrare

- **Single sign-on.** Chi accede per la prima volta con il provider di identità del progetto entra nei team indicati dal provider. Vedi [Ruoli e team per gli utenti SSO](/docs/identity/sso#ruoli-e-team-degli-utenti-sso).
- **SCIM.** Il tuo provider di identità crea le persone e le aggiunge ai team predefiniti della connessione. Vedi [SCIM](/docs/identity/scim#come-avviene-il-provisioning-di-un-utente-di-progetto).
- **L'Admin Dashboard.** In un'installazione self-hosted, un amministratore principale può aggiungere qualcuno a un progetto e accettare l'invito per lui. Vedi [Utenti, team e autorizzazioni](/docs/permissions/index#utenti). Un amministratore principale può anche creare l'account di qualcuno in **Utenti** con **Crea: Utente**: inserisce un nome e un'email, e OneUptime invia a quell'indirizzo un link per scegliere una password, valido una volta, per 7 giorni. Per impostare lui stesso la password, apre **Altri campi**. Se l'email non viene inviata, gli viene mostrato il link da inviare di persona.

## Risoluzione dei problemi

:::details "This person has already been invited to this team, or is a member of it"
La persona è già in quel team, come membro o con un invito che non ha accettato. Aprila in **Utenti** per vedere i suoi team, oppure invitala in un altro team. Se non si è ancora unita, **Invia di nuovo l'invito** nel menu della sua riga le manda di nuovo l'email di invito.
:::

:::details "You have reached the user limit for the free plan"
Su OneUptime Cloud, un progetto con il piano Free ha spazio per una persona. Cambia piano, poi invita di nuovo. Vedi [Cambiare il piano](/docs/configuration/billing#cambiare-il-piano).
:::

:::details "Too many invitations were sent to this email address in the last hour"
Il tuo progetto può inviare a un indirizzo 10 inviti all'ora, ai suoi team e alle sue pagine di stato private insieme. Gli inviti di altri progetti non contano. Attendi un'ora, poi invita di nuovo la persona.
:::

:::details "This invitation cannot be sent right now"
OneUptime invia a un indirizzo non più di 50 inviti all'ora da tutti i progetti insieme, e questo andrebbe oltre. Non è stato creato nulla. Riprova tra un'ora.
:::

:::details "You can remove this person from only some of their teams, so you can't remove them from the project"
Il tuo ruolo rimuove persone solo da alcuni team del progetto, come quelli di cui sei proprietario, e questa persona è anche in altri. Rimuovila dai tuoi team nella sua pagina **Team**, oppure chiedi a un Proprietario del progetto o a un Amministratore del progetto di rimuoverla dal progetto.
:::

:::details L'email di invito non è arrivata, o il suo link è scaduto
L'invito non dipende dall'email. Chiedi alla persona di registrarsi con l'indirizzo invitato: OneUptime invia a quell'indirizzo un nuovo link per completare la creazione dell'account. Chi ha già un account accede e trova l'invito ad aspettarlo.

Per vedere se è partita, apri la scheda **E-mail** dei **Log di notifica** del progetto: la riga di ogni invito dice se è stato inviato, e perché no. Su un server self-hosted, un amministratore principale trova anche ogni email che il server non è riuscito a inviare nel suo [log delle email](/docs/emails/email-providers#vedere-che-cosa-ha-inviato-il-server).

Su un server self-hosted che non può ancora inviare email, nemmeno la registrazione può inviare un nuovo link via email: chiede invece alla persona di farsi dare il suo link di invito. Quando l'amministratore del server avrà [configurato l'email](/docs/emails/smtp#aprire-il-modulo), la registrazione funziona come sopra. Fino ad allora, un amministratore principale può inviarle un nuovo link, che funziona una volta, solo per quell'indirizzo, per 7 giorni: in **Utenti**, apri il menu della riga della persona, **⋯**, e fai clic su **Ottieni link di invito**.
:::

:::details Una persona mostra Email non inviata
Il servizio di posta ha rifiutato la sua ultima email di invito, quindi non le è arrivato nulla. Punta su **Email non inviata**, o toccala, per vederne il motivo, come lo riporta la scheda **E-mail** dei **Log di notifica** del progetto. Controlla l'indirizzo invitato, poi, quando l'email funziona, apri il menu della riga della persona in **Utenti**, **⋯**, e fai clic su **Invia di nuovo l'invito**: appena l'email parte, la persona compare di nuovo come **Invito inviato**. Su un server self-hosted, l'amministratore del server può invece inviarle il suo link di invito: un amministratore principale fa clic su **Ottieni link di invito** nello stesso menu.
:::

:::details Una persona mostra Email respinta
Il servizio di posta ha inviato la sua ultima email di invito, e il suo stesso server di posta l'ha rifiutata definitivamente, come fa con un indirizzo che non esiste o una casella chiusa. Punta su **Email respinta**, o toccala, per vedere la risposta di quel server, come la riporta la scheda **E-mail** dei **Log di notifica** del progetto. Controlla l'indirizzo invitato, poi apri il menu della riga della persona in **Utenti**, **⋯**, e fai clic su **Invia di nuovo l'invito**: appena l'email parte, la persona compare di nuovo come **Invito inviato**. Se l'indirizzo è sbagliato, fai clic su **Rimuovi dal progetto** nello stesso menu, e invita l'indirizzo giusto.
:::

:::details Invita utente dice che gli utenti sono gestiti da SCIM Push Groups
Il tuo provider di identità gestisce i team del progetto. Invita o rimuovi le persone nel provider di identità, oppure disattiva Push Groups in **Impostazioni del progetto → Sicurezza → SCIM** per gestirle qui.
:::

## Passi successivi

:::cards
- [Utenti, team e autorizzazioni](/docs/permissions/index): Decidere che cosa può fare ogni team.
- [Impostazioni del progetto](/docs/configuration/project-settings): Tutto ciò che vale per l'intero progetto.
- [Il tuo account](/docs/introduction/your-account): Accesso, profilo e i progetti di cui fai parte.
- [SCIM](/docs/identity/scim): Lasciare che il tuo provider di identità gestisca persone e team.
:::
