# Fatturazione e utilizzo

Su OneUptime Cloud, un progetto paga il suo piano, per utente, e ciò che usa: telemetria, monitor attivi, e i messaggi e il lavoro dell'IA che paga con saldi prepagati. Questa pagina mostra dove vedere e cambiare ciascuno, e chi può farlo. Un'installazione self-hosted non ha fatturazione, né nessuna di queste pagine.

:::cards
- [Il tuo piano e le postazioni](#il-tuo-piano-e-le-postazioni): Quanto costa il piano, e chi conta come postazione.
- [Metodi di pagamento](#metodi-di-pagamento): La carta su cui vengono addebitate le fatture.
- [Fatture](#fatture): Pagarle, scaricarle e controllare che cosa hai usato.
- [Saldi prepagati](#saldi-prepagati): Messaggi e IA, ricaricati a mano o in automatico.
:::

## Che cosa paga un progetto

```mermaid title="Che cosa paga un progetto su OneUptime Cloud"
flowchart TB
    project["Il tuo progetto"] --> plan["Il piano:<br/>un prezzo<br/>per utente<br/>al mese"]
    project --> usage["A consumo:<br/>telemetria<br/>e monitor"]
    project --> balances["Saldi prepagati:<br/>messaggi e IA"]
    plan --> invoices["Fatture,<br/>addebitate sul<br/>tuo metodo<br/>di pagamento"]
    usage --> invoices
    balances --> recharge["Ricaricati dalla<br/>stessa carta"]
```

| Cosa | Come viene addebitato |
| --- | --- |
| Il piano | Un prezzo per utente al mese, fatturato mensilmente o annualmente. Ogni persona del progetto è una postazione. |
| Telemetria | $0.10 per GB acquisito, con 15 giorni di conservazione. Una conservazione più lunga costa di più, e una conservazione inferiore a 7 giorni si paga come 7 giorni: vedi [Quanto costa la conservazione](/docs/telemetry/data-retention#quanto-costa-la-conservazione). |
| Session replay | $2 per GB, con 15 giorni di conservazione. Solo dal piano Growth in su: con un piano inferiore non viene registrato nulla e non viene fatturato nulla. |
| Monitor attivi | $1 per monitor al mese. Ogni monitor tranne uno manuale è attivo, anche quando è disattivato. |
| SMS, chiamate, WhatsApp e Telegram | Pagati con il saldo del progetto man mano che ogni messaggio viene inviato. |
| OneUptime AI | Pagata con i crediti IA del progetto, a meno che non giri sul tuo provider LLM. |

La [pagina dei prezzi](https://oneuptime.com/pricing) confronta i piani.

## Prima di iniziare

- **OneUptime Cloud.** La sezione **Fatturazione e fatture** delle **Impostazioni del progetto** esiste solo su OneUptime Cloud ed è chiusa all'inizio: fai clic sul suo titolo per aprirla.
- **Un ruolo che può leggere la fatturazione.** I Proprietari del progetto, chi ha **Manage Billing** e i tre ruoli di fatturazione leggono ogni pagina di fatturazione. Vedi [Chi può fare che cosa](#chi-può-fare-che-cosa).

## Il tuo piano e le postazioni

Vai a **Impostazioni del progetto → Fatturazione e fatture → Fatturazione**. La scheda **Piano attuale** mostra il piano del progetto e il suo prezzo per utente, e **Postazioni**: una per ogni persona del progetto.

Una persona conta come postazione dal momento in cui la inviti, prima ancora che accetti, finché non la rimuovi. Per cambiare il numero di postazioni, invita o rimuovi persone: vedi [Invitare persone](/docs/permissions/inviting-people).

## Cambiare il piano

:::steps
### Aggiungere prima un metodo di pagamento

Un cambio di piano richiede un metodo di pagamento. Senza, **Cambia piano** apre invece **Add a Payment Method**: vedi [Metodi di pagamento](#metodi-di-pagamento).

### Fare clic su Cambia piano

Nella scheda **Piano attuale**, fai clic su **Cambia piano**. I piani si aprono sul periodo per cui il progetto è fatturato; passa da **Mensile** ad **Annuale** per vedere gli altri prezzi.

### Scegliere il piano

Ogni piano mostra il suo prezzo per utente, e **Piano attuale** segna quello su cui si trova il progetto. La nota sotto i piani dice che cosa succede alla tua prova: **La tua prova gratuita continua** finché il progetto è ancora in prova, e **Cambiare piano non avvia una prova gratuita** quando non lo è più.

### Salvare la modifica

Fai clic su **Salva modifiche**. Un piano a pagamento viene fatturato dal momento in cui passi a esso, e ogni persona che inviti con quel piano viene fatturata quando la inviti.
:::

Le chiavi API funzionano solo dal piano Growth in su, e sotto il piano Scale le connessioni SCIM si limitano a rimuovere persone. Un piano che le ferma dice quante prima che tu lo scelga, e la pagina **Fatturazione** mostra **Non incluso in questo piano** finché sono ferme. Non si elimina nulla: tornano a funzionare con un piano che le include.

Gli override della conservazione ancora impostati continuano ad applicarsi sotto il piano Scale, e la telemetria si paga per i giorni che fissano. Puoi [rimuoverli](/docs/telemetry/data-retention#quando-il-piano-o-la-licenza-non-include-più-le-sostituzioni) su ogni piano.

> [!NOTE]
> Hai acquistato OneUptime tramite un rivenditore o un marketplace cloud (AWS Marketplace, Microsoft Marketplace, Google Cloud Marketplace o Vercel Marketplace)? La pagina **Fatturazione** lo dice. Un rivenditore cambia il piano per te, e un marketplace addebita il piano e l'utilizzo del progetto sulla tua fattura cloud.

## Metodi di pagamento

La scheda **Metodi di pagamento** elenca le carte del progetto. Le fatture vengono addebitate automaticamente su quella predefinita.

:::steps
### Fare clic su Aggiungi metodo di pagamento

Nella scheda **Metodi di pagamento**, fai clic su **Aggiungi metodo di pagamento**.

### Inserire la carta

Inserisci i dati di pagamento e fai clic su **Save payment method**. Il metodo che aggiungi diventa quello predefinito, e aggiungerne uno attiva l'utilizzo a consumo. Non cambia il tuo piano.
:::

- **Imposta come predefinito** rende un altro metodo dell'elenco quello su cui vengono addebitate le fatture e i rinnovi dell'abbonamento.
- Il progetto tiene sempre almeno un metodo di pagamento: aggiungine un altro prima di eliminare l'ultimo.

## Indirizzo di fatturazione ed email delle fatture

La scheda **Dettagli aziendali / Indirizzo di fatturazione** contiene ciò che le tue fatture dicono di te. Fai clic su **Aggiorna** e compila due passaggi:

| Passaggio | Campi |
| --- | --- |
| **Indirizzo di fatturazione** | **Dettagli aziendali / Indirizzo di fatturazione**: la ragione sociale dell'azienda, l'indirizzo e la partita IVA o il codice fiscale. **Paese**: il tuo paese di fatturazione. |
| **Fatture** | **Email amministrazione / contabilità**: dove vanno fatture, ricevute e avvisi di fatturazione, più indirizzi separati da virgole. **Invia le fatture via email**: inviare lì ogni fattura appena viene emessa, e quella di una ricarica una volta pagata. |

## Fatture

**Impostazioni del progetto → Fatturazione e fatture → Fatture** elenca le fatture del progetto, ognuna con **Numero della fattura**, **Data della fattura**, **Importo** e **Stato della fattura**.

- **Paga la fattura** paga una fattura ancora da saldare.
- **Scarica** apre la fattura in PDF. Su una fattura ancora da saldare, si trova nel menu **⋯** della riga.

Quando la tua banca sta ancora elaborando un pagamento, OneUptime lo segnala: alcune banche impiegano fino a 2 giorni per confermare un pagamento con carta, e la fattura si aggiorna da sola. Non pagarla di nuovo.

## Cronologia utilizzo

**Impostazioni del progetto → Telemetria e APM → Utilizzo** mostra quanta telemetria ha inviato il progetto, per giorno, segnale e risorsa: vedi [Utilizzo della telemetria](/docs/telemetry/usage). Su OneUptime Cloud, il suo elenco **Cronologia di utilizzo della telemetria** dice anche quanto è costato ogni giorno, una riga per prodotto, servizio e giorno:

| Colonna | Che cosa mostra |
| --- | --- |
| **Prodotto** | Log, tracce, metriche e gli altri tipi di telemetria. |
| **Giorno** | Il giorno dell'invio. |
| **Servizio** | Il servizio, oppure l'host, il cluster o l'altra risorsa, che l'ha inviata. |
| **Dati acquisiti (in GB)** | Quanto è arrivato. |
| **Conservazione dei dati (in giorni)** | Per quanto tempo viene conservata: la media, quando una parte viene conservata più a lungo del resto. Ogni record si paga per i giorni in cui viene conservato. |
| **Costo totale** | Quanto è costata, in dollari statunitensi. |

L'utilizzo di un giorno compare quando il giorno è finito, entro le 08:00 UTC circa del giorno dopo. Filtra per **Prodotto**, **Giorno** o **Servizio** per trovare che cosa è cresciuto.

Per inviare meno, un [filtro di scarto](/docs/telemetry/drop-filters-and-scrub-rules) butta via i log e gli span che non leggi mai prima che vengano salvati, e ciò che scarta non viene fatturato. Prima che tu ne salvi uno, il suo modulo dice quanta della telemetria dell'ultimo giorno seleziona, e che cosa toglierebbe ai monitor, alle dashboard, agli SLO e agli Eventi di sicurezza che leggono gli stessi record: vedi [Che cosa toglierebbe un filtro](/docs/telemetry/drop-filters-and-scrub-rules#che-cosa-toglierebbe-un-filtro).

## Saldi prepagati

I messaggi SMS, le chiamate, WhatsApp e Telegram si pagano con il saldo del progetto, e OneUptime AI con i suoi crediti IA. Li ricarichi entrambi in anticipo:

| Saldo | Dove |
| --- | --- |
| SMS, chiamate, WhatsApp e Telegram | **Impostazioni del progetto → Notifiche → Canali di notifica** |
| OneUptime AI | **Impostazioni del progetto → IA → Crediti IA** |

:::steps
### Aggiungere al saldo subito

Nella scheda **Saldo attuale** della pagina, fai clic su **Aggiungi al saldo**. Inserisci un importo da $20 a $1,000 e fai clic su **Aggiungi al saldo**. L'importo viene addebitato sulla carta del progetto.

### Oppure lasciarlo ricaricare da solo

Nella scheda **Ricarica automatica**, fai clic su **Modifica: Ricarica automatica** e attiva **Abilita ricarica automatica**. All'inizio è disattivata. Una volta attiva, OneUptime aggiunge $20 ogni volta che il saldo scende a $10, oppure gli importi che scegli.
:::

Quando un saldo non basta, il messaggio non viene inviato oppure OneUptime AI si ferma, e i Proprietari del progetto ricevono un'email. Vedi [Quando una chiamata non viene inviata](/docs/on-call/escalation-rules#quando-un-avviso-non-viene-inviato) e [Quando i crediti IA finiscono](/docs/ai/ai-sre#quando-i-crediti-ia-si-esauriscono).

## Chi può fare che cosa

| Per | Serve |
| --- | --- |
| Leggere le pagine di fatturazione: il piano, le fatture, l'utilizzo, i saldi e i metodi di pagamento | Proprietario del progetto, **Manage Billing**, **Amministratore della fatturazione**, **Membro della fatturazione** o **Visualizzatore della fatturazione** |
| Scaricare una fattura | Proprietario del progetto, Amministratore del progetto, **Manage Billing**, **Read Invoices**, **Amministratore della fatturazione** o **Membro della fatturazione** |
| Cambiare l'indirizzo di fatturazione e l'email delle fatture | Proprietario del progetto, **Manage Billing**, **Amministratore della fatturazione** o **Membro della fatturazione** |
| Attivare o disattivare SMS, chiamate, WhatsApp o Telegram | Proprietario del progetto, **Manage Billing** o **Amministratore della fatturazione** |
| Aggiungere un metodo di pagamento | Proprietario del progetto, **Manage Billing** o **Create Payment Method** |
| Pagare una fattura | Proprietario del progetto, **Manage Billing** o **Edit Invoices** |
| Cambiare il piano, aggiungere a un saldo o cambiare la ricarica automatica | Proprietario del progetto o **Manage Billing** |

Un pulsante che non puoi usare appare bloccato e dice chi può. Vedi [Utenti, team e autorizzazioni](/docs/permissions/index#team) per i ruoli di fatturazione.

## Impostazioni che richiedono un piano

Su OneUptime Cloud, queste impostazioni di amministrazione richiedono un piano. Una pagina di cui non hai il piano mostra che cosa fa la funzionalità e il piano che le serve.

| Impostazione | Il piano che richiede |
| --- | --- |
| Etichette | Growth |
| Chiavi API | Growth |
| I tuoi server SMTP e account Twilio | Growth |
| I tuoi provider LLM | Growth |
| Collegare client MCP | Growth |
| Creare team | Scale |
| SSO, OIDC e SCIM | Scale |
| Override della conservazione | Scale |
| Log di audit | Enterprise |

Anche la [Riproduzione delle sessioni](/docs/telemetry/session-replay) e l'[Analisi del prodotto](/docs/rum/product-analytics) richiedono il piano Growth.

## Disdire il piano

Per non pagare più le postazioni, passa il progetto al piano gratuito. Nella scheda **Annulla piano**, fai clic su **Passa al piano gratuito**: OneUptime dice cosa smette di funzionare con il piano gratuito, e cambia il piano del progetto quando fai di nuovo clic su **Passa al piano gratuito**. Come ogni cambio di piano, serve un Proprietario del progetto o **Manage Billing**, e un metodo di pagamento.

- **Non viene eliminato nulla.** I tuoi monitor, incidenti, pagine di stato e la loro cronologia restano. Le funzionalità che il piano gratuito non include smettono di funzionare, e tornano a funzionare quando torni a un piano che le include.
- **L'utilizzo viene ancora fatturato.** Il pagamento a consumo continua con il piano gratuito: la telemetria che inviano i tuoi servizi, e ogni monitor che non è un monitor manuale. Smetti di inviare telemetria ed elimina i monitor che non ti servono più per fermare anche questi addebiti.
- **Domande sulla tua fattura?** Fai clic su **Contatta l'assistenza** nella stessa scheda per scrivere a support@oneuptime.com.

Eliminare il progetto ferma ogni fatturazione, e rimuove per sempre tutto ciò che contiene, la telemetria entro un giorno: vedi [Eliminare il progetto](/docs/configuration/project-settings#eliminare-il-progetto). Un progetto acquistato tramite un rivenditore si disdice con il rivenditore, e uno acquistato tramite un marketplace cloud sul marketplace.

## Risoluzione dei problemi

:::details "Add a payment method in Project Settings > Billing and Invoices > Billing before using paid monitoring or telemetry"
Un progetto con il piano Free ha bisogno di un metodo di pagamento prima di creare monitor attivi o inviare telemetria, perché si pagano a consumo. Aggiungine uno in [Metodi di pagamento](#metodi-di-pagamento). I monitor manuali restano gratuiti.
:::

:::details Un banner rosso dice che ci sono fatture non pagate
Un progetto con fatture non pagate diventa inattivo, e viene eliminato se restano non pagate. Apri **Fatture** e fai clic su **Paga la fattura** su ognuna ancora da saldare.
:::

:::details Un banner rosso dice che l'acquisto su un marketplace è terminato
L'acquisto su AWS Marketplace, Microsoft Marketplace o Google Cloud Marketplace che pagava il progetto è stato annullato. Il progetto è inattivo: non vi viene monitorato nulla e tutto ciò che contiene viene conservato. Un Proprietario del progetto o qualcuno con **Manage Billing** può continuare a usarlo in due modi. Funziona di nuovo subito, e ciò che ha utilizzato prima non viene fatturato di nuovo.

- **Paga con carta.** Nella pagina **Fatturazione**, aggiungi un metodo di pagamento, fai clic su **Paga con carta** nella scheda **Piano attuale**, scegli un piano e fai clic su **Salva modifiche**. Da quel momento il piano viene addebitato sulla carta.
- **Acquista di nuovo OneUptime** su uno di questi marketplace e scegli questo progetto quando configuri l'acquisto.
:::

:::details Cambia piano apre Add a Payment Method
Il progetto non ha ancora un metodo di pagamento. Aggiungine uno, poi cambia il piano.
:::

:::details L'elenco Cronologia di utilizzo della telemetria è vuoto
L'utilizzo si conta per giorno, e un giorno compare quando è finito, entro le 08:00 UTC circa del giorno dopo. Un progetto che non ha inviato telemetria non ha righe.
:::

## Passi successivi

:::cards
- [Impostazioni del progetto](/docs/configuration/project-settings): Tutto il resto che vale per l'intero progetto.
- [Invitare persone](/docs/permissions/inviting-people): Aggiungere le persone per cui sono le tue postazioni.
- [Conservazione dei dati](/docs/telemetry/data-retention): Conservare la telemetria per il tempo necessario, e non oltre.
- [Filtri di scarto e regole di mascheramento](/docs/telemetry/drop-filters-and-scrub-rules): Smettere di pagare la telemetria che non usi.
:::
