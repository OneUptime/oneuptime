# Impostazioni notifiche

Le impostazioni delle notifiche decidono quali aggiornamenti vi raggiungono sugli elementi vostri, come un incidente, un monitor o una pagina di stato, e sui vostri turni di reperibilità, e su quali canali. Non vi chiamano mai: chiamare è compito delle vostre regole di reperibilità. Le impostate in **Impostazioni utente → Impostazioni notifiche**, con un interruttore per evento e canale.

:::cards
- [Come funzionano le impostazioni](#come-funzionano-le-impostazioni): Un interruttore per evento e canale, inviato a ogni metodo verificato.
- [Cambiare un'impostazione](#cambiare-unimpostazione): Tre clic, salvati subito.
- [Cosa è attivo per un nuovo membro](#cosa-è-attivo-per-un-nuovo-membro): Le impostazioni predefinite, scheda per scheda.
- [Meno e-mail](#meno-e-mail): Raggruppare le raffiche, o lasciar perdere quelle di routine.
:::

## Come funzionano le impostazioni

```mermaid title="Un aggiornamento su un elemento vostro, e dove va"
flowchart TB
    event["Un aggiornamento, come<br/>una nota sul vostro<br/>incidente"] --> setting["La vostra impostazione<br/>per quell'evento"]
    setting -->|"e-mail attiva"| emails["Ogni indirizzo<br/>e-mail verificato"]
    setting -->|"tutto spento"| nothing["Non viene inviato nulla"]
```

- Ogni riga è un evento, e ogni colonna un canale: E-mail, SMS, Chiamata, Push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost e Webhook. Slack, Microsoft Teams e Mattermost sono colonne solo se il progetto li ha collegati. Un canale non ancora configurato non è una colonna: è elencato in **Canali non ancora configurati**, sopra le schede, come link per configurarlo.
- WhatsApp consegna solo messaggi approvati da Meta, e OneUptime li ha per gli aggiornamenti su incidenti, avvisi, episodi, monitor, sonde, agenti IA, pagine di stato, eventi di manutenzione e la maggior parte dei turni di reperibilità. Gli altri aggiornamenti, come lo stato di uno SLO, una chiamata persa, un caso di sicurezza o il diventare proprietari di un servizio, non hanno un interruttore WhatsApp, e il loro riquadro dice che WhatsApp non è disponibile. Vi arrivano dagli altri canali.
- Un canale attivo invia a ogni metodo verificato che avete su di esso in questo progetto, non a uno solo.
- Un canale attivo senza un metodo verificato dietro non invia nulla. La sua colonna mostra **Configura** sotto il nome, e i suoi interruttori si possono solo disattivare. **Your setup checklist** lo segnala anche, in **Staying informed**.
- Un aggiornamento va ai proprietari dell'elemento: le persone indicate come proprietari e i membri dei suoi team proprietari. Quando un elemento non ha proprietari, va invece ai Proprietari del progetto. Chi è già stato raggiunto dalla chiamata di reperibilità di un nuovo incidente, avviso o episodio non riceve di nuovo la notifica della sua creazione. Un evento sull'essere stati aggiunti come proprietari va solo alla persona aggiunta. Se OneUptime si ferma mentre sta inviando un aggiornamento ai proprietari di un elemento, le persone a cui non era ancora arrivato lo ricevono quando OneUptime torna, qualche minuto dopo, e nessuno lo riceve due volte. Il feed di un incidente, un avviso, un episodio o un evento di manutenzione nomina, sotto **Mostra proprietari**, i proprietari che un aggiornamento ha raggiunto e quelli che non ha raggiunto, con il motivo, ad esempio che l'aggiornamento è disattivato nelle loro impostazioni.
- I casi di sicurezza non hanno proprietari. Un nuovo caso va a tutti coloro che possono vedere i casi del progetto, a partire dalla priorità che ciascuno sceglie, e un caso assegnato alle persone a cui è assegnato. Vedete [Casi di sicurezza](/docs/telemetry/security-cases#notifiche).
- Ogni e-mail ai proprietari termina con un link "Manage notification preferences" che riporta a questa pagina.

## Cambiare un'impostazione

:::steps
### Aprite le vostre impostazioni

Andate in **Impostazioni utente → Impostazioni notifiche**. Le schede sono **Incidenti**, **Avvisi**, **Monitoraggio**, **Pagine di stato**, **Manutenzione programmata**, **Reperibilità** e **Sicurezza**.

### Trovate l'evento

Ogni scheda contiene uno o più riquadri, come **Episodi di incidenti** nella scheda **Incidenti**. Ogni riga è un evento, con una frase che dice quando viene inviato. Sopra i riquadri, la scheda dice per quanti dei suoi eventi ricevete avvisi, e tramite quali canali.

### Fate clic su un canale

Fate clic sull'interruttore di un canale per attivarlo, e di nuovo per disattivarlo. La prima riga di un riquadro, **Tutti gli eventi**, attiva o disattiva un canale per ogni evento del riquadro. Ogni modifica si salva subito, e il riquadro mostra **Salvato**.
:::

## Cosa è attivo per un nuovo membro

Quando entrate in un progetto, questi eventi partono attivi, via e-mail. Tutto il resto parte disattivato, e non invia nulla finché non attivate un canale.

| Scheda | Attivi via e-mail | Disattivati finché non li attivate |
| --- | --- | --- |
| **Incidenti** | **Incidente creato**, **Stato dell'incidente modificato**, **Promemoria incidente**, **SLA dell'incidente violato**, **Episodio dell'incidente creato**, **Stato dell'episodio dell'incidente modificato**, **Incidente aggiunto all'episodio dell'incidente**, e anche via push: **Menzionato in un post-mortem** | **Nota dell'incidente pubblicata**, **Aggiunto come proprietario dell'incidente**, **Assegnato a un incidente**, **Nota dell'episodio dell'incidente pubblicata**, **Aggiunto come proprietario dell'episodio di incidente** |
| **Avvisi** | **Avviso creato**, **Stato dell'avviso modificato**, **Promemoria avviso**, **Episodio di avviso creato**, **Stato dell'episodio di avviso modificato**, **Avviso aggiunto all'episodio di avviso** | **Nota dell'avviso pubblicata**, **Aggiunto come proprietario dell'avviso**, **Nota dell'episodio di avviso pubblicata**, **Aggiunto come proprietario dell'episodio di avviso** |
| **Monitoraggio** | **Stato della sonda modificato per il tuo monitor**, **Il monitor non ha sonde attive**, **Stato dell'SLO modificato**, **Aggiunto come proprietario dell'SLO**, **Eccezione assegnata a me**, **Stato della sonda modificato**, **Sonda indietro di una versione principale**, **Aggiunto come proprietario della sonda**, **Aggiunto come proprietario della tabella**, **Aggiunto come proprietario della pipeline**, **Aggiunto come proprietario di un servizio o di un'infrastruttura**, **Un budget cloud supera una soglia**, **Aggiunto come proprietario della dashboard**, **Aggiunto come proprietario del flusso di lavoro**, **Flusso di lavoro in errore**, **Aggiunto come proprietario del runbook**, **Aggiunto come proprietario del gruppo di monitor**, **Aggiunto come proprietario del Runner**, **Stato del Runner modificato**, **Token API XCP-ng in scadenza** | **Monitor creato**, **Stato del monitor modificato**, **Aggiunto come proprietario del monitor**, **Stato dell'agente IA modificato**, **Aggiunto come proprietario dell'agente IA**, **Report dei costi cloud** |
| **Pagine di stato** | **La mia nota pubblica approvata o rifiutata**, e anche via push: **Nota pubblica in attesa della mia approvazione** | **Pagina di stato creata**, **Annuncio della pagina di stato pubblicato**, **Aggiunto come proprietario della pagina di stato** |
| **Manutenzione programmata** | **Promemoria manutenzione** | **Evento di manutenzione creato**, **Stato della manutenzione modificato**, **Nota di manutenzione pubblicata**, **Aggiunto come proprietario della manutenzione** |
| **Reperibilità** | **Inizi la reperibilità**, **Sei il prossimo in reperibilità**, **Termini la reperibilità**, **Aggiunto alla policy di reperibilità**, **Rimosso dalla policy di reperibilità**, **Chiamata persa**, **Aggiunto come proprietario della policy di reperibilità**, **Aggiunto come proprietario della pianificazione di reperibilità**, **Aggiunto come proprietario della policy chiamate in entrata**, e anche via push: **Prima dell'inizio del mio turno di reperibilità**, **Il mio prossimo turno di reperibilità viene riassegnato** | Nessuno |
| **Sicurezza** | **Aggiunto come proprietario dell'archivio dati**, e anche via push: **Nuovo caso di sicurezza** (casi con priorità Alta e Critica), **Caso di sicurezza assegnato a me**, **Passaggio di playbook in attesa della mia approvazione**, **Obiettivo di risposta di un caso di sicurezza**, **Attività di un caso di sicurezza assegnata a me**, **Passaggio di un caso di sicurezza che non regge più**, **OneUptime AI ha affidato un caso di sicurezza alle persone**, **Una caccia ha trovato eventi di sicurezza** | Nessuno |

> [!IMPORTANT]
> **Stato del monitor modificato** parte disattivato. Per sapere quando un monitor vostro va giù o torna su, attivatelo nella scheda **Monitoraggio**.

**Aggiunto come proprietario di un servizio o di un'infrastruttura**, nel riquadro **Servizi e infrastruttura**, è un solo interruttore per ogni servizio, applicazione RUM, database, coda, host, cluster, risorsa cloud e altro elemento di infrastruttura di cui diventate proprietari. Il messaggio dice di quale si tratta.

**Aggiunto come proprietario del gruppo di monitor**, nel riquadro **Monitor**, e **Aggiunto come proprietario del Runner**, nel riquadro **Dashboard e automazione**, vi avvisano quando qualcuno vi aggiunge come proprietari di un gruppo di monitor o di un Runner.

**Stato del Runner modificato**, nel riquadro **Dashboard e automazione**, vi avvisa una volta quando un Runner di vostra proprietà va offline, dopo 5 minuti senza heartbeat, e una volta quando torna. Un Runner che continua a cadere e a tornare vi avvisa una volta, non ogni volta. Un Runner senza proprietari avvisa i Proprietari del progetto. Dopo che OneUptime stesso è stato inattivo, i Runner hanno 5 minuti per ricollegarsi prima che uno venga segnalato offline.

**Flusso di lavoro in errore**, nel riquadro **Dashboard e automazione**, vi avvisa una volta quando un flusso di lavoro di vostra proprietà inizia ad andare in errore, e una volta quando torna a funzionare. Un flusso di lavoro che va in errore di tanto in tanto vi avvisa una volta, non ogni volta. Un flusso di lavoro senza proprietari avvisa i Proprietari del progetto. Vedete [Sapere quando un flusso di lavoro va in errore](/docs/workflows/runs-and-logs#sapere-quando-un-flusso-di-lavoro-va-in-errore).

**Sonda indietro di una versione principale**, nel riquadro **Sonde**, vi avvisa una volta quando una sonda personalizzata di vostra proprietà resta indietro di una o più versioni principali rispetto a OneUptime, con ciò che le manca finché non viene aggiornata. Una sonda senza proprietari avvisa i Proprietari del progetto.

## I vostri turni

La scheda **Reperibilità** riguarda voi e gli elementi di reperibilità vostri:

- **Inizi la reperibilità**, **Sei il prossimo in reperibilità** e **Termini la reperibilità** seguono i vostri turni nelle pianificazioni di reperibilità di cui fate parte. Su un livello con ore attive seguono il turno, non ogni sua fascia: inizi la reperibilità quando si apre la sua prima fascia e la termini quando si chiude l'ultima. Per essere avvisato prima di ogni fascia, usa **Prima dell'inizio del mio turno di reperibilità**.
- **Aggiunto alla policy di reperibilità** e **Rimosso dalla policy di reperibilità** vi dicono quando una policy di reperibilità inizia o smette di avvisarvi: quando una delle sue regole di escalation vi nomina o smette di nominarvi, quando entrate nel progetto, e quando entrate in un team che una delle sue regole nomina o lo lasciate. Entrare o uscire ve lo dice una volta per policy, con ognuna delle sue regole che è cambiata. Essere tolti da una regola o lasciare un team ve lo dice solo se due minuti dopo nient'altro in quella policy vi avvisa più, quindi se venite spostati in un'altra regola o in un altro team sapete solo di quello nuovo. Non viene inviato nulla prima che entriate in un progetto, né quando ne venite rimossi.
- **Prima dell'inizio del mio turno di reperibilità** invia promemoria prima dei vostri turni (1 giorno prima per impostazione predefinita), agli orari che scegliete subito sotto o in **Impostazioni utente → Profilo e calendario → Feed calendario**, e **Il mio prossimo turno di reperibilità viene riassegnato** vi dice quando qualcun altro copre un turno di cui avevate ricevuto il promemoria. Vedete [Feed calendario](/docs/on-call/calendar-feeds#promemoria-e-avvisi-di-riassegnazione).
- **Chiamata persa**, nel riquadro **Policy chiamate in entrata**, dice ai proprietari di una policy di chiamate in entrata che chi ha chiamato non ha raggiunto nessuno. Vedete [Politica chiamate in arrivo](/docs/on-call/incoming-call-policy#chiamate-perse).
- **Aggiunto come proprietario della policy di reperibilità**, **Aggiunto come proprietario della pianificazione di reperibilità** e **Aggiunto come proprietario della policy chiamate in entrata** vi dicono quando diventate proprietari di uno di essi, tramite una regola dei proprietari o una persona nella sua pagina Proprietari.

## Casi di sicurezza

La scheda **Sicurezza** riguarda i casi di sicurezza che potete vedere:

- **Nuovo caso di sicurezza** ha una priorità sotto il suo nome: la priorità minima dei casi che vi vengono notificati. È **Alta e superiori**, a meno che non scegliate **Solo Critica**, **Media e superiori**, **Bassa e superiori** o **Ogni caso**.
- **Caso di sicurezza assegnato a me** segue i casi assegnati a voi e ai team di cui fate parte.
- **Passaggio di playbook in attesa della mia approvazione** vi chiede di approvare o rifiutare un passo di playbook su un caso in cui potete approvare.

Vedete [Casi di sicurezza](/docs/telemetry/security-cases#notifiche).

## Approvazione delle note pubbliche

Il riquadro **Approvazione delle note pubbliche**, nella scheda **Pagine di stato**, riguarda le note pubbliche che attendono un'approvazione prima di essere pubblicate, in un progetto che la richiede:

- **Nota pubblica in attesa della mia approvazione** vi dice che una nota pubblica, o una sua modifica, attende un passaggio che approvate, per nome o tramite un team. Non vi viene chiesto di una nota che avete inviato, né di un passaggio successivo a uno che avete approvato. Per ogni passaggio vi viene chiesto una volta: quando la nota lo raggiunge, o quando diventate uno dei suoi approvatori mentre la nota attende, perché i passaggi di approvazione sono cambiati o siete entrati in un team che un passaggio nomina. È attiva all'inizio via email e via push, e **Email Rollup** non la trattiene mai: i clienti per cui la nota è scritta la stanno aspettando.
- **La mia nota pubblica approvata o rifiutata** vi dice che una nota che avete inviato per l'approvazione è stata approvata e pubblicata, oppure rifiutata, con il motivo. È attiva all'inizio via email.

Vedete [Approvazione delle note pubbliche](/docs/incidents/notes-owners-and-feed#approvazione-delle-note-pubbliche).

## Meno e-mail

Questi interruttori decidono quali aggiornamenti vi raggiungono, non quante e-mail ne risultano. **Impostazioni utente → Preferenze e-mail** ha due riquadri per questo, entrambi solo per voi, in questo progetto:

- **Email Rollup** raccoglie una raffica di aggiornamenti in un'unica e-mail: i primi arrivano ancora uno alla volta, il resto insieme qualche minuto dopo.
- **Fewer routine emails** disattiva, con **Reduce routine emails**, le e-mail su note, nuovi proprietari, nuovi monitor e pagine di stato, aggiunte agli episodi e modifiche alle politiche di reperibilità.

Vedete [Riepilogo delle notifiche](/docs/emails/notification-rollup).

## Risoluzione dei problemi

:::details Un interruttore è attivo, ma non arriva nulla
Controllate di avere un metodo verificato su quel canale in **Impostazioni utente → Metodi di notifica**. Per SMS, chiamate, WhatsApp e Telegram, anche il progetto deve avere il canale attivo.
:::

:::details Non c'è un interruttore WhatsApp per un aggiornamento
WhatsApp consegna solo messaggi approvati da Meta, e OneUptime non ne ha per quell'aggiornamento, quindi il suo riquadro dice che WhatsApp non è disponibile. Scegliete un altro canale, come SMS o Push.
:::

:::details Sono proprietario di un monitor, ma non so mai quando va giù
**Stato del monitor modificato** parte disattivato. Attivate un canale per esso, nella scheda **Monitoraggio**.
:::

:::details Ricevo ancora e-mail dopo aver disattivato tutto
Le chiamate seguono le vostre regole di reperibilità, non questi interruttori, e le e-mail di accesso, sicurezza e fatturazione non sono aggiornamenti su elementi. Ogni progetto ha le sue impostazioni, quindi controllate il progetto da cui è arrivata l'e-mail. Vedete [Come contattarmi](/docs/notifications/on-call-rules).
:::

## Passi successivi

:::cards
- [Metodi di notifica](/docs/notifications/notification-methods): Aggiungete i metodi a cui inviano le vostre impostazioni.
- [Come contattarmi](/docs/notifications/on-call-rules): Decidete come una chiamata vi raggiunge.
- [Riepilogo delle notifiche](/docs/emails/notification-rollup): Meno e-mail, più complete, durante una raffica.
- [Come OneUptime vi raggiunge](/docs/notifications/index): Come si combinano metodi, regole e impostazioni.
:::
