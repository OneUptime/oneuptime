# Pianificazioni di reperibilità

Una pianificazione di reperibilità decide chi è reperibile in ogni momento. Le persone vi si alternano: ognuna è reperibile per un periodo, poi subentra la successiva. Aggiungi una pianificazione alle regole di escalation di una policy di reperibilità, e la policy avvisa chi è reperibile in essa quando si attiva quel livello.

> [!NOTE]
> Su OneUptime Cloud, le pianificazioni di reperibilità fanno parte del piano **Growth** e superiori. Una pianificazione che un progetto ha ancora continua ad avvisare le persone che contiene, tramite le regole di escalation che la nominano, anche dopo la fine di una prova Growth o un downgrade del piano. Per questo, sotto **Growth**, la pagina **Pianificazioni di reperibilità** mostra la nota sul piano con, sotto, le pianificazioni ancora configurate, che lì puoi eliminare. Creare o modificare una pianificazione richiede **Growth**.

:::cards
- [Chi si alterna](#chi-si-alterna): Crea una pianificazione con la sua prima rotazione.
- [Livelli](#livelli): Sovrapponi rotazioni, limita gli orari di reperibilità e aggiungi una copertura di riserva.
- [Quando qualcuno è assente](#quando-qualcuno-è-assente): Saltare qualcuno nella rotazione finché non torna.
- [Festività](#festività): Registra una sola volta le festività del tuo team e sospendi la reperibilità di un livello in quei giorni.
- [Orari di reperibilità](#orari-di-reperibilità): Indica che una pianificazione deve avere qualcuno di turno solo durante le ore attive dei suoi livelli.
- [API e Terraform](#creare-pianificazioni-con-lapi-o-terraform): Crea pianificazioni e rotazioni come codice.
:::

## Chi si alterna

Quando crei una pianificazione nella pagina **Pianificazioni di reperibilità**, il modulo chiede il suo **Nome** e **Chi si alterna?**. Le persone che scegli diventano il primo livello della pianificazione, **Layer 1**, reperibile 24 ore su 24.

:::steps
1. Vai in **Reperibilità** > **Pianificazioni di reperibilità** e fai clic su **Crea pianificazione di reperibilità**.
2. Inserisci un **Nome**. Un nome già usato da un'altra pianificazione del progetto viene rifiutato, comunque siano scritte maiuscole, minuscole e spazi, così ogni selettore distingue le pianificazioni tra loro.
3. In **Chi si alterna?**, fai clic su **Aggiungi utente** e scegli le persone, nell'ordine in cui si alternano.
4. Se vuoi, apri **Altri campi** per cambiare quanto dura ogni turno, il fuso orario, la descrizione o le etichette.
5. Fai clic su **Crea pianificazione di reperibilità**. La nuova pianificazione si apre poi nella sua pagina **Livelli**, dove puoi cambiare la rotazione o aggiungere altri livelli.
:::

Le persone si alternano una alla volta, e la prima è reperibile non appena la pianificazione viene creata:

```mermaid title="Layer 1 con tre persone e turni di 1 settimana"
flowchart TB
    alice["Alice<br/>settimana 1"] -->|"passaggio"| bob["Bob<br/>settimana 2"]
    bob -->|"passaggio"| carol["Carol<br/>settimana 3"]
    carol -->|"di nuovo alla prima"| alice
```

**Chi si alterna?** è facoltativo. Se lo lasci vuoto, la pianificazione parte senza livelli: non mette nessuno in reperibilità finché non aggiungi un livello nella sua pagina **Livelli**. Quella pagina si apre con **Layer 1** pronto da compilare, e nulla viene salvato finché non fai clic su **Salva modifiche**. La domanda viene posta solo a chi può aggiungere livelli.

Tutto il resto si trova in **Altri campi**, chiuso finché non lo apri:

| Campo | Che cosa fa |
| --- | --- |
| **Ogni turno dura** | **1 giorno**, **1 settimana**, **2 settimane** o **1 mese**, e **1 settimana** se non lo cambi. Viene chiesto non appena qualcuno si alterna. Ogni persona è reperibile per quel tempo, poi subentra la successiva, all'ora del giorno in cui è stata creata la pianificazione. |
| **Fuso orario** | Il fuso orario in cui valgono gli orari di passaggio e gli orari di reperibilità. Parte dal tuo. Cambiarlo in seguito lascia ogni orario così come si legge: un passaggio alle 09:00 resta alle 09:00, e una fascia di lunedì resta di lunedì. Ogni fuso orario segue le regole attuali della sua regione: America/Vancouver (Columbia Britannica) resta su UTC-7 tutto l'anno dal 2026. |
| **Descrizione** | Note sulla pianificazione. |
| **Etichette** | Etichette per trovare e raggruppare la pianificazione. |

Finché qualcuno si alterna e in **Altri campi** non cambia nulla, la sua intestazione chiusa dice cosa succederà: ogni persona è reperibile per una settimana, poi subentra la successiva.

Anche una persona invitata al progetto che non vi è ancora entrata può alternarsi, ma nulla la avvisa finché non accetta il suo invito, e non le viene detto nulla. Il suo turno è un buco di copertura, e i canali e il feed di ogni policy di reperibilità che avvisa la pianificazione lo dicono, nominandola con il nome scritto con il suo invito, mai con il suo indirizzo e-mail: "⚠️ Nobody is paged for Payments through schedule Primary until tomorrow at 5:50 PM, when @bob takes over: Ivy is on call but hasn't joined the project yet." Anche `/oneuptime oncall` in Slack e `oncall` in Microsoft Teams lo dicono. Appena entra, gli avvisi la raggiungono, le viene detto quali policy di reperibilità la avvisano ora, e i canali ricevono "📞 Ivy has joined the project and is now on call for Payments until tomorrow at 5:50 PM, then @bob." Fino ad allora, [Prontezza e report](/docs/on-call/readiness) la elenca, con cosa fare.

## Livelli

La rotazione di una pianificazione è fatta di livelli, nella sua pagina **Livelli**. I livelli si leggono dall'alto verso il basso: il livello più alto con qualcuno reperibile è quello che avvisa, quindi metti la rotazione principale in alto e la copertura di riserva sotto.

```mermaid title="Il livello più alto con qualcuno reperibile è quello che avvisa"
flowchart TB
    start["Un livello avvisa<br/>la pianificazione"] --> first{"Qualcuno reperibile<br/>nel livello più alto?"}
    first -->|"Sì"| pageTop["Avvisare<br/>quella persona"]
    first -->|"No"| next{"Qualcuno reperibile<br/>nel livello<br/>successivo?"}
    next -->|"Sì"| pageNext["Avvisare<br/>quella persona"]
    next -->|"No"| gap["Nessuno viene avvisato<br/>un buco di copertura"]
```

**Aggiungi livello** aggiunge un livello che parte come il primo: reperibile da adesso, ogni persona per una settimana, 24 ore su 24. Espandi un livello per aggiungervi persone e per cambiare quando inizia, ogni quanto passa il turno, quando avviene il primo passaggio e gli orari di reperibilità:

| Campo | Che cosa imposta |
| --- | --- |
| **Nome del livello** | Che cosa copre il livello, ad esempio «Primario feriale». |
| **Cadenza** | Quanto dura ogni turno: **Giornaliera**, **Settimanale** o **Personalizzato**, impostato in **Ruota ogni**. |
| **Giorno e ora del cambio turno** | Quando ogni turno passa alla persona successiva: un giorno e un'ora per i turni contati in settimane, altrimenti solo l'**Ora del cambio turno**. |
| **Ore attive** | Gli orari in cui il livello è reperibile, nel fuso orario della pianificazione: **24/7**, **Orario lavorativo (lun–ven, 9:00–17:00)**, **Sere feriali e fine settimana**, **Solo giorni feriali** o **Personalizzato**, per **Orari specifici del giorno** o **Orari specifici della settimana**. Fuori da questi orari subentrano i livelli inferiori. |
| **Festività** | Un calendario delle festività, nelle quali il livello non è reperibile, oppure **Nessuno: reperibile anche nelle festività**. Vedi [Festività](#festività). |
| **Valido dal** | In **Altri campi**: quando la prima persona del livello entra in reperibilità. |

Una fascia di **Orari specifici della settimana** va dal giorno e dall'ora sotto **Da:** al giorno e all'ora sotto **A:**, e i giorni che mostra sono i giorni in cui è reperibile. Una fascia i cui orari cadono in giorni diversi da quelli con cui è stata salvata, come una scritta tramite l'API con gli orari datati in altri giorni, o una salvata prima che cambiasse il fuso orario della sua pianificazione, è contrassegnata con **Ore attive da verificare** sul suo livello e sotto indica con quali giorni è stata salvata. Resta reperibile nei giorni mostrati, e **Salva modifiche** la mantiene lì: scegli i giorni che intendi prima di salvare.

Con le ore attive, ogni fascia è un turno a sé. Dalle 17:00 alle 07:00 è un solo turno, che finisce alle 07:00 del mattino dopo: nella **Cronologia delle reperibilità**, nelle email, nell'app mobile e in Slack e Microsoft Teams allo stesso modo, nel fuso orario della pianificazione e anche nelle notti del cambio d'ora. Il turno di una persona comprende tutte le sue fasce fino al passaggio successivo, e viene avvisata una volta per ogni verso: "You are now on-call" quando inizia la prima fascia del suo turno, con la fine di quella fascia e la fine del suo turno, e "You are no longer on-call" quando finisce l'ultima fascia, non a ogni fascia. Per ricevere un promemoria prima di ogni fascia, scegli un orario in **Ricordamelo prima dei turni**, come descrive [Feed calendario](/docs/on-call/calendar-feeds#promemoria-e-avvisi-di-riassegnazione). Quando tra due sue fasce è reperibile qualcun altro, per una sostituzione o un livello inferiore, o una modifica dei livelli dà la fascia successiva a qualcun altro, è un passaggio di turno e viene annunciato come tale. Il suo tempo di reperibilità continua a essere registrato fascia per fascia, e i canali e il feed della policy di reperibilità continuano a dire ogni volta chi è reperibile.

Per cambiare quale livello viene prima, usa le frecce sulla scheda di un livello: **Sposta il livello in alto (priorità più alta)** o **Sposta il livello in basso (priorità più bassa)**.

Le modifiche a chi si alterna aspettano che tu le salvi, così puoi farne diverse e controllarle prima che il turno di qualcuno cambi. Trascina le persone in un nuovo ordine, aggiungi o rimuovi persone, sposta un livello in alto o in basso o eliminane uno, e la pagina mostra ogni modifica prima che sia salvata:

- Chi hai aggiunto è contrassegnato con **Nuovo**, e chi hai trascinato in un nuovo posto con **Spostato**. Le persone che hai rimosso sono elencate in **Rimossi al salvataggio**, ognuna con **Annulla**.
- Un livello che elimini indica che verrà eliminato al salvataggio, con **Annulla**.
- Ogni livello e la pianificazione finale mostrano la rotazione come sarà. La pianificazione finale è contrassegnata con **Include modifiche non salvate**.
- Una barra in fondo alla pagina elenca le modifiche, con **Salva modifiche** e **Scarta**.

**Salva modifiche** salva tutte le modifiche in una volta. Chi è di turno viene poi calcolato una sola volta, per i livelli come sono stati salvati: chi entra o esce dal turno, o è il prossimo, lo viene a sapere una volta, non una volta per ogni modifica. **Scarta** riporta i livelli a com'erano all'ultimo salvataggio. Lasciare la pagina prima di salvare chiede prima conferma: **Salva modifiche** salva e poi lascia la pagina, **Continua a modificare** resta sulla pagina, e **Scarta modifiche** la lascia senza salvare.

Se qualcun altro ha modificato i livelli dopo che hai aperto la pagina, le tue modifiche non vengono salvate sopra le sue. La barra lo dice, e **Ricarica livelli** mostra i livelli come sono ora, così puoi rifare le tue modifiche. Anche un livello aggiunto con **Aggiungi livello** e una modifica alle impostazioni di un livello aspettano **Salva modifiche**.

Ogni persona ha un proprio colore, così puoi seguirla a colpo d'occhio: su ogni livello, nella pianificazione finale e nelle sue sostituzioni, e nella **Cronologia delle reperibilità**. In una pianificazione fino a otto persone non ce ne sono due dello stesso colore, e aggiungere qualcuno non cambia mai il colore degli altri.

## Quando qualcuno è assente

Quando qualcuno va in vacanza, saltalo finché non torna. Nella pagina **Livelli** della pianificazione, espandi un livello e fai clic su **Salta fino a…** accanto al suo nome. Si apre il modulo per le assenze con quella persona in **Chi è assente?**, **Persona successiva nella rotazione** in **Chi sostituisce?** e **Inizia** da adesso: imposta **Termina** su quando torna e salva. **Si applica a** dice dove viene saltata quella persona: parte da **Questa pianificazione**. Scegli **Tutte le policy** per chi è del tutto assente, o una sola policy che usa la pianificazione. Se ha già un'assenza in quegli orari, il modulo lo dice accanto agli orari mentre li scegli, con **Modifica quella sostituzione** per modificare invece quella.

Mentre è assente:

- Ognuno dei suoi turni passa alla persona successiva del livello che non è assente: in questa pianificazione o, con **Tutte le policy**, in ogni pianificazione di cui fa parte. I turni degli altri non si spostano, e i suoi tornano suoi appena rientra.
- Se tutti in un livello sono assenti, il livello non ha nessuno di reperibilità e subentrano i livelli sottostanti. Il livello mostra **Tutti in questo livello sono assenti in questo momento**.
- Con **Tutte le policy**, anche le regole di escalation che la avvisano direttamente, o tramite un team, la saltano. L'esecuzione della policy indica che è assente e fino a quando.
- La sua riga nel livello indica fino a quando è assente, e la pianificazione finale e la **Cronologia delle reperibilità** mostrano chi ha ciascuno dei suoi turni. Nel calendario della pianificazione finale ognuno di quei turni è contrassegnato da **⇄** e nomina entrambe le persone: chi è reperibile e di chi è il turno.

Se invece scegli qualcuno in **Chi sostituisce?**, è quella persona, e non la rotazione, a prendere i turni della persona assente in questa pianificazione. Con **Tutte le policy**, riceve tutti gli avvisi della persona assente, da ogni pianificazione e da ogni policy.

Un'assenza aggiunta così è elencata nella pagina **Sostituzioni** della pianificazione, con tutte le altre sostituzioni che cambiano chi è reperibile qui, e con ciò che ciascuna cambia in più, e tra le sostituzioni utente della pianificazione nella sua pagina **Livelli**. In entrambe, **Termina ora** fa rientrare prima la persona. Se il ruolo del tuo team è limitato a ciò che possiede o ad alcune etichette, **Si applica a** offre solo ciò su cui puoi aggiungere sostituzioni; se sono più policy e non la pianificazione, le selezioni in **Policy di reperibilità**, con una sostituzione per policy. **Salta fino a…** è bloccato e dice perché solo dove non puoi su nessuna. Vedi [Sostituzioni utente](/docs/on-call/user-overrides).

Con l'API, una sostituzione utente (`/api/on-call-duty-policy-user-override`) creata senza `routeAlertsToUserId` salta la persona in `overrideUserId` da `startsAt` a `endsAt`, nella pianificazione di `onCallDutyPolicyScheduleId`, o ovunque se non ne è indicata nessuna.

La **Panoramica** di una pianificazione ha una scheda **Usato da**: le policy di reperibilità le cui regole di escalation chiamano chi è reperibile, con le regole che lo fanno. Se nessuna lo fa, lo dice e rimanda alle policy di reperibilità. Eliminare la pianificazione, dalla sua pagina o dall'elenco, dice prima quali policy chiamano tramite essa. Le policy che non puoi aprire vengono contate, non nominate. Una pianificazione che ha lo stesso nome di un'altra pianificazione, da prima che i nomi dovessero essere diversi, è contrassegnata con **Stesso nome di un'altra pianificazione** nell'elenco **Pianificazioni di reperibilità**, che indica quante sono: confronta i loro livelli, poi rinominane una con **Rinomina** nella sua riga.

## Festività

Le festività si registrano una sola volta, in un calendario delle festività, invece che con una sostituzione per ogni persona in ogni festività:

:::steps
1. Vai in **Reperibilità** > **Calendari delle festività** e fai clic su **Crea: Calendario delle festività**. Dagli un **Nome**, ad esempio «Danimarca».
2. Nella pagina del calendario, fai clic su **Aggiungi: Festività** per ogni festività, con il suo **Nome** e il **Primo giorno**, e un **Ultimo giorno** per una festività di più giorni.
3. Nella pagina **Livelli** di una pianificazione, espandi un livello, scegli il calendario in **Festività** e fai clic su **Salva modifiche**.
:::

Invece di inserire le festività a mano, un calendario può seguire un calendario pubblico delle festività: in **Link del calendario**, nella sua pagina, fai clic su **Aggiungi link** e incolla il link iCal (.ics) di quel calendario. OneUptime lo legge subito e poi ogni giorno, e ne tiene gli eventi di tutto il giorno come festività, così quelle dell'anno prossimo ci sono già senza che nessuno debba inserirle. Il link viene salvato cifrato e non viene più mostrato: la scheda mostra il sito da cui viene letto, quando è stato letto l'ultima volta e cosa è andato storto se una lettura non è riuscita.

Un calendario è condiviso da tutto il progetto: possono seguirlo le pianificazioni di qualsiasi team. Per questo crearne, modificarne o eliminarne uno, o una sua festività, richiede un'autorizzazione per le pianificazioni di reperibilità [con ambito su tutte le risorse del progetto](/docs/permissions/index#ambito-fin-dove-arriva-unautorizzazione-concessa). Se il tuo ruolo è limitato a ciò che possiedi o ad alcune etichette, i pulsanti sono bloccati e dicono perché; vedi comunque tutti i calendari e puoi sceglierne uno per un livello delle tue pianificazioni.

In ogni festività, dall'inizio del giorno alla sua fine sull'orologio della pianificazione, nessuno del livello è reperibile:

- Subentrano i livelli sottostanti, come fanno fuori dalle sue ore attive. Se sotto non c'è nessun livello, nessuno viene avvisato.
- I turni proseguono come sempre: una festività non sposta il turno di nessuno.
- Chi entra nel livello in seguito è libero nelle festività fin da subito, senza dover aggiungere nulla per quella persona.
- La scheda del livello nomina il calendario, e il livello, la pianificazione finale, la **Cronologia delle reperibilità** e i feed del calendario escludono le festività.

Per esempio, un livello reperibile dal lunedì al venerdì dalle 08:00 alle 16:00 in Europe/Copenhagen, non reperibile nelle festività di un calendario che contiene il 25 dicembre, non ha nessuno reperibile venerdì 25 dicembre 2026, e torna reperibile dalle 08:00 di lunedì 28 dicembre. Una regola di reperibilità che chiama solo durante l'orario di lavoro può escludere le stesse festività: vedi [Regole e impostazioni degli avvisi](/docs/alerts/settings) e [Impostazioni e automazione degli incidenti](/docs/incidents/settings). Può farlo anche l'[orario di servizio](/docs/slo/introduction#orario-di-servizio) di uno SLO o di una pagina di stato.

## Orari di reperibilità

Una pianificazione copre 24 ore su 24, salvo indicazione contraria: ogni momento in cui nessuno vi è di turno è un buco di copertura. Per un team di turno solo in orario d'ufficio, i cui livelli sono attivi dal lunedì al venerdì dalle 08:00 alle 16:00, ogni sera e ogni fine settimana diventa così un buco.

Per avere qualcuno di turno solo durante le ore attive dei livelli, apri la **Panoramica** della pianificazione e attiva **Solo durante le ore attive dei livelli** nella scheda **Orari di reperibilità**. L'impostazione viene salvata appena la cambi, ed è disattivata per ogni pianificazione finché non la attivi. Gli orari di reperibilità della pianificazione sono allora le ore in cui almeno uno dei suoi livelli è attivo: le **Ore attive** di ogni livello, da quando il livello inizia, senza le sue **Festività**. Al di fuori è fuori orario, quando nessuno deve essere di turno:

- La pianificazione finale indica **Fuori orario** e fino a quando, invece di un buco, e conta solo gli orari di reperibilità quando dice quanto è coperto.
- La **Cronologia delle reperibilità** non disegna alcun buco fuori dagli orari di reperibilità, e indica **Fuori orario** sotto il nome della pianificazione.
- L'elenco **Pianificazioni di reperibilità** e le policy di reperibilità che chiamano tramite la pianificazione indicano anch'essi **Fuori orario**, e lo stato della configurazione non la conta come una pianificazione senza nessuno di turno.
- Un buco dentro gli orari di reperibilità resta un buco, segnalato come prima.

Nessuna chiamata va persa per il fuori orario. Quando una chiamata passa per tutte le regole di escalation senza raggiungere nessuno mentre una pianificazione chiamata dalle sue regole è fuori orario, la sua esecuzione attende come **In attesa**, dice quando iniziano le chiamate e chiama di nuovo dalla prima regola di escalation quando iniziano gli orari di reperibilità della pianificazione. Se l'incidente o l'avviso viene riconosciuto o risolto prima, l'esecuzione termina senza chiamare. Una chiamata di prova non attende: mostra cosa farebbe una chiamata adesso.

Orari di reperibilità che non ricominciano entro 62 giorni non sono fuori orario: se allora nessuno è di turno, è un buco. Finché una pianificazione copre 24 ore su 24, la sua pianificazione finale e la sua pagina **Livelli** indicano quando i suoi buchi cadono fuori dalle ore attive dei livelli, con un link all'interruttore.

## Creare pianificazioni con l'API o Terraform

Le pianificazioni di reperibilità sono la risorsa `/api/on-call-duty-policy-schedule`; i loro livelli e le persone che vi appartengono sono le risorse `/api/on-call-duty-schedule-layer` e `/api/on-call-duty-schedule-layer-user`.

- Creare una pianificazione con `firstLayerUsers` (un elenco di ID utente, nell'ordine in cui si alternano) nei suoi `miscDataProps` le dà il suo primo livello, come fa la dashboard: **Layer 1**, reperibile da adesso, 24 ore su 24. `firstLayerRotation` indica quanto dura ogni turno, come una rotazione del tipo `{"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 1}}`; senza, una settimana. Ogni utente deve essere membro del progetto e il chiamante deve poter creare livelli, altrimenti la pianificazione non viene creata.
- Una pianificazione creata senza di essi non ha livelli, come prima; la risorsa Terraform delle pianificazioni non li invia.
- Un livello creato senza `rotation` passa il turno ogni settimana, e uno senza `restrictionTimes` è reperibile 24 ore su 24, come inizia un nuovo livello nella dashboard.
- I calendari delle festività sono la risorsa `/api/holiday-calendar`, e le loro festività la risorsa `/api/holiday`: i campi `startsOn` e `endsOn` di una festività sono date come `2026-12-25`, e il `calendarUrl` di un calendario, il suo link iCal, si può scrivere ma non viene mai restituito in lettura. Il campo `holidayCalendarId` di un livello è il calendario nelle cui festività il livello non è reperibile; `null` lo rende di nuovo reperibile nelle festività.
- Il campo `coversOnlyActiveHours` di una pianificazione, `false` se non impostato, è `true` quando qualcuno deve essere di turno solo durante le ore attive dei suoi livelli. `rosterOffHoursUntil` è di sola lettura: mentre la pianificazione è fuori orario, indica quando iniziano i suoi orari di reperibilità.
- I `restrictionTimes` di un livello, le sue ore attive, indicano il tipo sotto `restrictionType`: `None` (reperibile 24 ore su 24), `Daily` o `Weekly`. Viene letto anche `restictionType`, la grafia precedente senza la seconda "r", e ogni risposta riporta il tipo sotto entrambe, così un client o una configurazione Terraform scritti con l'una o con l'altra continuano a funzionare; il livello viene salvato con `restrictionType`. `restictionType` nelle risposte è deprecato: le risposte lo riportano fino alla prima versione principale rilasciata il 1° giugno 2027 o dopo, e le scritture lo leggeranno sempre. Scrivi `restrictionType`.
- Una fascia `Weekly`, `{"startDay", "startTime", "endDay", "endTime"}`, è reperibile nei giorni che indica: i suoi `startTime` e `endTime` devono cadere nei suoi `startDay` e `endDay` nel fuso orario della pianificazione. Una fascia il cui orario cade in un altro giorno viene rifiutata con un `400` che indica la fascia, il giorno in cui cade il suo orario e un orario nel giorno indicato da inviare al suo posto. Un giorno omesso è il giorno in cui cade il suo orario. Una fascia rinviata esattamente come la contiene il livello non viene valutata di nuovo, così un client che legge un livello e lo riscrive non viene rifiutato per questo. In una pianificazione senza fuso orario, i cui orari sono letti in UTC, un orario viene rifiutato solo se non cade nel suo giorno in nessun fuso orario.
- L'aggiornamento di OneUptime sposta ogni fascia salvata i cui orari cadono in giorni diversi da quelli che indica, e in nessun fuso orario in quei giorni, nei giorni che indica alla stessa ora del giorno, e ricalcola chi è reperibile. Una fascia i cui orari cadono nei suoi giorni in un altro fuso orario, come può accadere a una impostata in un altro fuso o salvata prima che cambiasse il fuso orario della sua pianificazione, viene lasciata com'è, così da avvisare come prima, e contrassegnata con **Ore attive da verificare**.
- Cambiare il `timezone` di una pianificazione da un fuso a un altro porta `startsAt`, `handOffTime` e `restrictionTimes` dei suoi livelli sull'orologio del nuovo fuso: ognuno vi indica la stessa data, lo stesso giorno e la stessa ora del giorno di prima. Dare a una pianificazione il suo primo fuso orario, o toglierglielo, mantiene gli istanti come sono.
- Una scrittura che lascerebbe un livello reperibile in nessun momento viene rifiutata con un `400` che indica la chiave: un tipo mancante, sconosciuto o diverso nelle due grafie (un aggiornamento prende quello che differisce dal tipo attuale del livello); una fascia `Daily` i cui `startTime` e `endTime` non sono date e orari (`"09:00"` da solo viene rifiutato); una restrizione `Weekly` senza `weeklyRestrictionTimes`; o una fascia che si apre e si chiude alla stessa ora. Una `rotation` il cui `intervalType` non è `Hour`, `Day`, `Week`, `Month` o `Year` viene rifiutata allo stesso modo.
- Un livello salvato prima che queste scritture venissero rifiutate, senza un tipo che venisse letto, non era mai reperibile. L'aggiornamento di OneUptime legge ognuno di questi livelli in base alle ore che contiene, lo salva così e ricalcola chi è reperibile nella sua pianificazione, in modo che le sue persone vengano avvisate da quel momento e lo sappiano.
- Una modifica ai livelli di una pianificazione e alle persone che vi appartengono, fatta con l'API o Terraform, viene comunicata come un'unica modifica: chi è reperibile viene calcolato quando i livelli sono rimasti per mezzo minuto senza modifiche, e chi entra o esce dal turno, o è il prossimo, lo viene a sapere una volta, non una volta per ogni livello o persona scritti. Gli avvisi arrivano a chi i livelli rendono reperibile non appena ogni modifica è salvata.
- Per cambiare in un colpo solo chi fa i turni nei livelli di una pianificazione, come fa **Salva modifiche** nella pagina **Livelli**, leggi i livelli con `GET /api/on-call-duty-policy-schedule/<schedule-id>/layers` e rimandali, modificati, a `POST /api/on-call-duty-policy-schedule/<schedule-id>/save-layers`. Elencano ogni livello che la pianificazione mantiene, quello con la priorità più alta per primo, ciascuno con le sue persone nell'ordine dei turni: chi è già in un livello con il suo `layerUserId`, chi viene aggiunto con il solo `userId`. `deletedLayerIds` elenca i livelli da eliminare.
- Un salvataggio viene scritto per intero o per niente, e chi è reperibile viene calcolato una volta sola, subito. Uno fatto dopo che qualcun altro ha cambiato i livelli viene rifiutato con 409, perché il suo `basedOnVersion` non è più quello dei livelli: rileggi i livelli e applica la modifica a ciò che c'è adesso. La risorsa Terraform `oneuptime_on_call_schedule_layers` salva così i livelli di una pianificazione.

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-policy-schedule \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "projectId": "<project-id>",
      "name": "Primary on-call",
      "timezone": "Europe/Berlin"
    },
    "miscDataProps": {
      "firstLayerUsers": ["<user-id-1>", "<user-id-2>", "<user-id-3>"],
      "firstLayerRotation": {"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 1}}
    }
  }'
```

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-schedule-layer \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "name": "Nights",
      "onCallDutyPolicyScheduleId": "<schedule-id>",
      "startsAt": "2026-11-23T08:00:00.000Z",
      "handOffTime": "2026-11-30T08:00:00.000Z",
      "rotation": {"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": {"_type": "PositiveNumber", "value": 1}}},
      "restrictionTimes": {"_type": "RestrictionTimes", "value": {
        "restrictionType": "Daily",
        "dayRestrictionTimes": {
          "startTime": {"_type": "DateTime", "value": "2026-01-05T17:00:00+01:00"},
          "endTime": {"_type": "DateTime", "value": "2026-01-05T07:00:00+01:00"}
        }
      }}
    }
  }'
```

```bash
curl -X PUT https://oneuptime.com/api/on-call-duty-schedule-layer/<layer-id> \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "restrictionTimes": {"_type": "RestrictionTimes", "value": {
        "restrictionType": "Weekly",
        "weeklyRestrictionTimes": [{
          "startDay": "Monday",
          "startTime": {"_type": "DateTime", "value": "2026-01-05T09:00:00+01:00"},
          "endDay": "Friday",
          "endTime": {"_type": "DateTime", "value": "2026-01-09T17:00:00+01:00"}
        }]
      }}
    }
  }'
```

```bash
curl https://oneuptime.com/api/on-call-duty-policy-schedule/<schedule-id>/layers \
  -H "apikey: $ONEUPTIME_API_KEY"

curl -X POST https://oneuptime.com/api/on-call-duty-policy-schedule/<schedule-id>/save-layers \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "basedOnVersion": "<the version the read answered>",
    "layers": [
      {
        "layerId": "<layer-id>",
        "users": [
          {"layerUserId": "<row-of-user-2>", "userId": "<user-id-2>"},
          {"layerUserId": "<row-of-user-1>", "userId": "<user-id-1>"},
          {"userId": "<user-id-4>"}
        ]
      }
    ],
    "deletedLayerIds": []
  }'
```

## Passaggi successivi

:::cards
- [Regole di escalation](/docs/on-call/escalation-rules): Fai avvisare questa pianificazione da un livello di una policy di reperibilità.
- [Cronologia delle reperibilità](/docs/on-call/schedule-timeline): Guarda tutte le pianificazioni affiancate, con i buchi di copertura.
- [Feed calendario](/docs/on-call/calendar-feeds): Porta i turni in Google Calendar, Outlook o Calendario di Apple.
- [Come contattarmi](/docs/notifications/on-call-rules): Decidete come vi raggiunge un avviso mentre siete reperibili.
:::
