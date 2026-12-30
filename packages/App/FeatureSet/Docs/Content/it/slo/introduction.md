# Panoramica degli SLO

Un obiettivo del livello di servizio (SLO) è un obiettivo di affidabilità per ciò che gestisci, come «disponibile il 99,9% del tempo su 30 giorni mobili» o «il 99,9% delle richieste di checkout va a buon fine». OneUptime misura ogni SLO rispetto al suo obiettivo ogni 5 minuti: invece di «funziona in questo momento?» puoi rispondere a «siamo stati abbastanza affidabili, su una finestra che conta per i nostri utenti, e quanto margine di errore ci resta?». Il [Glossario](/docs/introduction/glossary#slo) mette gli SLO accanto alle altre parole che OneUptime usa.

:::cards
- [Creare uno SLO](#creare-uno-slo): Cosa misura, un nome e un obiettivo. Tutto il resto parte da un valore predefinito.
- [Monitor e regole dei monitor](/docs/slo/monitor-rules): Scegli i monitor che uno SLO misura.
- [SLO di richieste e latenza](/docs/slo/request-slos): Misura le richieste dei servizi, dalle loro tracce.
- [Budget di errore](/docs/slo/error-budget): Quanta inattività consente un obiettivo e come torna disponibile.
- [Avvisi e incidenti di tasso di consumo](/docs/slo/burn-rate-alerts): Avvisa il tuo team quando il budget si consuma troppo in fretta.
:::

## Come funziona

Uno SLO misura una di due cose. Uno SLO di disponibilità dei monitor legge le cronologie di stato dei monitor collegati: gli stessi dati che mostrano le tue pagine di stato. Uno SLO di richieste conta le richieste servite dai suoi servizi, a partire dalle loro tracce: vedi [SLO di richieste e latenza](/docs/slo/request-slos). Il resto di questa pagina descrive gli SLO di disponibilità dei monitor, e gli SLO di richieste funzionano allo stesso modo salvo dove è detto altrimenti. Da questi dati OneUptime calcola quanta parte della finestra di conformità è stata tempo buono, quanto resta del budget di errore e con che velocità si consuma. Il tempo con il monitoraggio di un monitor disattivato è escluso: niente controlla il monitor in quel periodo, quindi quel tempo non consuma il budget di errore né conta come tempo buono. Lo stesso vale per il tempo prima del primo controllo di un monitor: finché niente ha controllato un monitor, il suo stato è solo quello operativo in cui viene creato ogni monitor, quindi uno SLO viene misurato dai primi controlli dei suoi monitor, e uno i cui monitor niente ha ancora controllato non ha niente da misurare finché non vengono controllati. Viene escluso anche il tempo in cui un incidente dichiarato a mano mette in pausa un monitor senza metterlo in uno stato (vedete [Monitoraggio mentre un incidente è aperto](/docs/incidents/declaring-incidents#monitoraggio-mentre-un-incidente-è-aperto)).

```mermaid title="Dai controlli dei monitor allo stato di uno SLO"
flowchart TB
    monitors["Monitor collegati allo SLO"] --> timeline["Le loro cronologie di stato"]
    timeline --> sli["SLI: quota di tempo buono<br/>nella finestra di conformità"]
    sli --> budget["Budget di errore rimanente"]
    budget --> status["Stato: Integro, At Risk<br/>o Budget Exhausted"]
    status --> owners["I proprietari dello SLO<br/>ricevono una notifica"]
    timeline --> burn["Tasso di consumo sulle<br/>finestre di ogni regola"]
    burn --> rules["Avvisi e incidenti per<br/>il tuo team di reperibilità"]
```

## Concetti chiave

Le parole usate in tutto OneUptime sono nel [Glossario](/docs/introduction/glossary).

| Termine | Significato |
| --- | --- |
| **SLI** (indicatore del livello di servizio) | La misura: la percentuale della finestra di conformità in cui i monitor dello SLO erano disponibili, o delle richieste dei suoi servizi che sono andate bene. |
| **SLO** (obiettivo del livello di servizio) | Un obiettivo per lo SLI, per esempio «almeno il 99,9% negli ultimi 30 giorni». |
| **Budget di errore** | L'inattività che l'obiettivo consente: `(100% − target) × window`. Al 99,9% su 30 giorni sono 43 minuti e 12 secondi. Per uno SLO di richieste, sono le richieste cattive che l'obiettivo consente: una ogni 1.000 al 99,9%. |
| **Tasso di consumo** | La velocità con cui si spende il budget rispetto a un ritmo regolare. Con un tasso di consumo di 1, il budget finisce esattamente alla fine della finestra. |

Un budget di errore trasforma l'affidabilità in qualcosa che puoi spendere. Se ne resta molto, rilascia più in fretta e prenditi dei rischi; se ne resta poco, rallenta e investi nella stabilità. Lo SLO dà a questa discussione un numero che tutti vedono.

## Creare uno SLO

Ti serve un ruolo che possa creare SLO: Proprietario del progetto, Amministratore del progetto o un ruolo personalizzato con il permesso Create Service Level Objective.

:::steps
### Aprire gli SLO

Apri **SLOs** dal menu **Prodotti** nella barra in alto. Si trova nel primo gruppo, accanto a monitor e incidenti. Fai clic su **Crea: Obiettivo del livello di servizio**.

### Scegliere cosa misura

In **Cosa misura**, lascia **Disponibilità dei monitor** per misurare la quota di tempo in cui i monitor sono disponibili. Scegli invece **Successo delle richieste** o **Latenza delle richieste** per misurare le richieste dei servizi, e scegli i loro **Servizi**: vedi [SLO di richieste e latenza](/docs/slo/request-slos). Scegli **Metrica** per contare gli eventi buoni di un contatore o di un istogramma inviato dai tuoi servizi: vedi [SLO basati su una metrica](/docs/slo/request-slos#slo-basati-su-una-metrica). Fai clic su **Avanti**.

### Dargli un nome e fissare un obiettivo

Inserisci un **Nome**, per esempio «API Availability», e un **Obiettivo (%)**: la quota di tempo, o di richieste, che deve essere buona. L'obiettivo parte da `99.9`. Deve essere maggiore di 0 e al massimo 99,999, perché un obiettivo del 100% non lascia alcun budget di errore da seguire.

### Controllare i valori predefiniti in Altri campi

**Altri campi** è chiuso, con una riga che dice cosa fanno i suoi valori predefiniti: lo SLO si misura su una finestra mobile di 30 giorni e diventa a rischio quando resta meno del 20% del suo budget di errore. Aprilo per cambiare uno dei campi della tabella qui sotto.

### Salvare lo SLO

Fai clic su **Crea: Obiettivo del livello di servizio**. OneUptime apre il nuovo SLO. La **Panoramica** di uno SLO di disponibilità dei monitor mostra **Choose what this SLO measures**, perché non ha ancora monitor.

### Collegare i monitor

Per uno SLO di disponibilità dei monitor, fai clic su **Crea una regola dei monitor** per collegare ogni monitor che corrisponde, ora e in futuro, oppure su **Aggiungi monitor** per sceglierli a mano. Vedi [Monitor e regole dei monitor](/docs/slo/monitor-rules).

### Vedere arrivare i primi numeri

OneUptime valuta gli SLO abilitati ogni 5 minuti. Lo SLI, il budget di errore e il grafico di consumo compaiono dopo la prima valutazione che ha dei monitor da misurare, o delle richieste da contare.
:::

I campi in **Altri campi**:

| Campo | Cosa imposti | Predefinito |
| --- | --- | --- |
| **Descrizione** | A cosa serve lo SLO. | Vuoto |
| **Soglia a rischio (%)** | La quota del budget di errore rimanente alla quale lo SLO passa a **A rischio**. Un numero intero da 0 a 100. | 20 |
| **Tipo di finestra** | **Mobile**: gli ultimi N giorni, che si recuperano man mano che la vecchia inattività esce dalla finestra. **Mese di calendario**: ogni mese a sé, azzerato il giorno 1. | **Mobile** |
| **Finestra (giorni)** | Solo finestre mobili: quanti giorni guardare indietro, da 1 a 366. Di solito 28 o 30. | 30 |
| **Fuso orario** | Solo mesi di calendario: il fuso orario in cui ogni mese inizia e finisce. | UTC |
| **Orario di servizio** | Quali ore contano: **24 ore su 24**, oppure **Solo durante l'orario di servizio**, per esempio dal lunedì al venerdì dalle 09:00 alle 17:00. Vedi [Orario di servizio](#orario-di-servizio). | **24 ore su 24** |
| **Etichette** | Etichette per organizzare e filtrare gli SLO. | Nessuna |

Tutto ciò che decide come misura lo SLO parte da un valore predefinito che cambi in seguito:

| Impostazione | Un nuovo SLO parte con | Dove cambiarla |
| --- | --- | --- |
| Monitor | Nessuno | **Monitor** o **Regole dei monitor** |
| Stati di inattività | Tutti gli stati non operativi del progetto | **Impostazioni** → **Calcolo del downtime** |
| Modalità multi-monitor | **Qualsiasi monitor inattivo** | **Impostazioni** → **Calcolo del downtime** |
| Valutazione | Attiva | **Impostazioni** → **Valutazione** |
| Regole del tasso di consumo | Una regola **Fast burn**, una regola **Slow burn** e una regola **Slow leak**, adattate alla finestra | **Regole di tasso di consumo** |

## Di cosa è fatto uno SLO

| Parte | Cosa decide |
| --- | --- |
| Cosa misura | **Disponibilità dei monitor**, **Successo delle richieste** o **Latenza delle richieste**. |
| Monitor o servizi | Da dove viene lo SLI: i monitor, collegati a mano o con le regole dei monitor (vedi [Monitor e regole dei monitor](/docs/slo/monitor-rules)), oppure i servizi di cui uno SLO di richieste conta le richieste. |
| Obiettivo | La quota di tempo buono che lo SLO promette, maggiore di 0 e al massimo 99,999. |
| Finestra di conformità | Il periodo su cui si misurano SLI e budget: una finestra mobile da 1 a 366 giorni, oppure un mese di calendario. |
| Orario di servizio | Quali ore di quel periodo contano: tutte, oppure solo quelle in cui servi i tuoi clienti. |
| Soglia a rischio | La quota di budget rimanente alla quale lo SLO passa a **A rischio**. |
| Stati di inattività | Quali stati dei monitor contano come inattività. |
| Modalità multi-monitor | Come si combina l'inattività di più monitor. |

### Quali stati contano come inattività

Ogni SLO ha il suo elenco di stati dei monitor che contano come inattività. Un nuovo SLO parte con tutti gli stati del progetto che non sono contrassegnati come operativi, come Degraded e Offline, come fanno le tue pagine di stato. Cambia l'elenco in **Impostazioni** → **Calcolo del downtime**. Lascialo vuoto per contare tutti gli stati non operativi, compresi quelli aggiunti al progetto in seguito.

> [!TIP]
> Misura gli stessi monitor in due modi con due SLO: uno SLO di disponibilità rigoroso in cui contano sia Degraded sia Offline, e uno SLO di interruzione totale più permissivo in cui conta solo Offline.

### Finestre di conformità

| Tipo di finestra | Come si comporta |
| --- | --- |
| **Mobile** | Guarda indietro di un numero fisso di giorni a partire da adesso. La vecchia inattività esce dalla finestra, quindi il budget torna poco a poco. |
| **Mese di calendario** | Misura dal primo del mese, nel fuso orario dello SLO (UTC per impostazione predefinita). Tutto il budget torna all'inizio di ogni mese. |

### Orario di servizio

Uno SLO conta ogni ora di ogni giorno, a meno che tu non gli dia un orario di servizio: le ore in cui prometti ai tuoi clienti che il servizio funziona, per esempio dal lunedì al sabato dalle 08:00 alle 20:00 e la domenica dalle 09:00 alle 19:00. Un'interruzione di notte non costa allora nulla del budget di errore, e una notte tranquilla non compensa un'interruzione a mezzogiorno.

Scegli **Solo durante l'orario di servizio** in **Orario di servizio**, sotto **Altri campi** quando crei lo SLO, o più tardi in **Impostazioni** → **Orario di servizio**. L'orario parte dal lunedì al venerdì dalle 09:00 alle 17:00 nel tuo fuso orario. Cambia i giorni e le ore, fai clic su **Aggiungi altri orari** per i giorni con ore diverse, e scegli un calendario delle festività in **Festività** perché le sue festività non contino: vedi [Festività](/docs/on-call/schedules#festività).

- **L'orario di servizio misura, non silenzia mai.** Controlli, incidenti, avvisi e reperibilità continuano 24 ore su 24.
- **Ogni numero è dell'orario di servizio**: lo SLI, il budget di errore, il tasso di consumo, i grafici e il [Report mensile](#il-report-mensile). Una riga accanto dice a quale orario si riferiscono.
- **La finestra mantiene la sua durata.** Una finestra mobile di 30 giorni resta gli ultimi 30 giorni, e il budget è una quota dell'orario di servizio al suo interno: vedi [Il budget dell'orario di servizio](/docs/slo/error-budget#il-budget-dellorario-di-servizio).
- **Al di fuori, lo SLO resta fermo.** I suoi numeri, il suo stato e i suoi avvisi di tasso di consumo aperti restano com'erano alla fine dell'orario di servizio, e riprendono con il successivo.
- **Puoi cambiarlo in qualsiasi momento.** Lo SLO e il suo report vengono misurati di nuovo sul nuovo orario. I punti già presenti nei suoi grafici della cronologia restano.
- **Un [controllo dei rilasci](/docs/slo/release-checks) lo ignora**, perché un rilascio può andare male anche di notte.

Con l'API o Terraform, l'orario è `serviceHours`, nella stessa forma dell'orario di lavoro di una regola di reperibilità, con `serviceHoursTimezone` e `serviceHoursHolidayCalendarId`: vedi [Valori scritti come JSON](/docs/api-reference/api-reference#valori-scritti-come-json).

### Più monitor su uno SLO

Quando uno SLO misura più di un monitor, la sua **Modalità multi-monitor** decide come si combina la loro inattività. Un nuovo SLO usa **Qualsiasi monitor inattivo**.

| Modalità | Come conta l'inattività | Usala quando |
| --- | --- | --- |
| **Qualsiasi monitor inattivo** | Ogni momento in cui almeno un monitor è fuori servizio conta come inattività per tutto lo SLO. Le interruzioni sovrapposte contano una volta sola. | I monitor insieme sono un solo servizio: se uno qualsiasi cade, gli utenti se ne accorgono. |
| **Media dei secondi dei monitor** | L'inattività di ogni monitor conta per conto suo, in media su tutto il tempo monitorato: SLI = 1 − (secondi di inattività di tutti i monitor ÷ secondi monitorati di tutti i monitor). | I monitor sono una flotta di risorse simili e un impatto parziale deve contare parzialmente. |

Per esempio, il monitor A è fuori servizio dalle 10:00 alle 11:00 mentre il monitor B resta disponibile. **Qualsiasi monitor inattivo** registra 60 minuti di inattività; **Media dei secondi dei monitor** registra l'equivalente di 30 minuti, perché uno dei due monitor è stato fuori servizio per un'ora. In quella modalità anche il budget si conta in secondi-monitor: vedi [Budget di errore](/docs/slo/error-budget).

## Stato dello SLO

OneUptime assegna uno stato a ogni SLO valutato:

| Stato | Cosa significa |
| --- | --- |
| **Integro** | Resta più budget della soglia a rischio. |
| **A rischio** | Il budget rimanente è sceso alla soglia a rischio o sotto: il 20% per impostazione predefinita. |
| **Budget esaurito** | Il budget è stato speso tutto, o superato. |
| **In attesa** | Niente ha ancora controllato i suoi monitor: un monitor creato un minuto fa, o una sonda self-hosted non connessa. Viene misurato a partire dal loro primo controllo. Uno SLO misurato finora solo fuori dal suo [orario di servizio](#orario-di-servizio) aspetta il successivo. |
| **Configurato male** | Lo SLO non si può misurare: non ha monitor, i suoi monitor non esistono più o non hanno ancora registrato uno stato nella sua finestra, oppure il suo obiettivo è fuori intervallo. Uno SLO di richieste è configurato male se non ha servizi, se non ha una soglia di latenza, o finché i suoi servizi non hanno servito una richiesta nella sua finestra. |
| **In pausa** | Ogni monitor che misura è archiviato o ha il monitoraggio attivo disattivato, a mano, da un incidente manuale o da una manutenzione programmata. Riprende da solo appena uno di essi torna a essere monitorato. |

Uno SLO disattivato o archiviato non viene valutato, quindi il suo stato resta com'era; l'elenco degli SLO mostra invece un'etichetta **Disabilitato** o **Archiviato**. I proprietari di uno SLO ricevono una notifica quando lo stato passa a **A rischio** o **Budget esaurito**: vedi [Budget di errore](/docs/slo/error-budget). Una regola può anche pubblicare le modifiche di stato in Slack, Microsoft Teams, Mattermost o Matrix: vedi [Modifiche di stato](/docs/slo/error-budget-policy#modifiche-di-stato).

## L'elenco degli SLO

La pagina **SLOs** elenca ogni SLO non archiviato, con stato, SLI, budget rimanente, tasso di consumo, obiettivo, finestra, monitor, etichette e proprietari. La sua colonna **Cosa misura** mostra i servizi di uno SLO di richieste dove mostra i monitor di uno SLO di uptime, e il filtro **Servizi** trova gli SLO che misurano un servizio.

- I riquadri sopra l'elenco contano gli SLO per stato: **Integro**, **A rischio**, **Budget esaurito**, **In attesa**, **Configurato male**, **In pausa** e **Disabilitato**. Compaiono non appena c'è uno SLO non archiviato. Fai clic su un riquadro per vedere solo quegli SLO, e di nuovo per vederli tutti.
- Seleziona degli SLO per aggiungere o togliere etichette e proprietari, attivarli o disattivarli, dare loro le [regole del tasso di consumo consigliate](/docs/slo/burn-rate-alerts#aggiungerle-a-molti-slo-in-una-volta) che ancora non hanno o la [policy del budget di errore consigliata](/docs/slo/error-budget-policy#la-policy-consigliata), archiviarli o eliminarli, tutti insieme.
- Il filtro **Distribuzioni** mostra gli SLO la cui policy del budget di errore congela le distribuzioni in questo momento, oppure quelli in cui le consente. Mostra la colonna **Distribuzioni** dal selettore delle colonne dell'elenco per vedere da quando ciascuno è congelato: vedi [Gate delle distribuzioni](/docs/slo/error-budget-policy#gate-delle-distribuzioni).
- La sezione **Impostazioni** del menu laterale contiene **Regole etichette** e **Regole del proprietario**, che etichettano i nuovi SLO e assegnano loro dei proprietari: vedi [Regole per etichette e proprietari](/docs/slo/label-and-owner-rules).
- La sezione **Avanzato** del menu laterale contiene **Archiviato**, l'elenco degli SLO archiviati.

## Le pagine di uno SLO

Apri uno SLO per vedere le sue pagine nel menu laterale:

| Pagina | Cosa mostra |
| --- | --- |
| **Panoramica** | Lo stato, i numeri principali, il consumo del budget di errore, l'attività recente, gli avvisi e gli incidenti aperti e le regole del tasso di consumo. |
| **Metriche** | Le metriche `oneuptime.slo.*` dello SLO, la cronologia a lungo termine del suo budget di errore e le metriche degli incidenti e degli avvisi che lo riguardano. Vedi [Metriche e dashboard degli SLO](/docs/slo/metrics). |
| **Report mensile** | Come è andato lo SLO in ogni mese di calendario e sull'intero periodo. Vedi [Il report mensile](#il-report-mensile). |
| **Incidenti** | Gli incidenti dichiarati dalle sue regole del tasso di consumo e dalla sua policy del budget di errore. Il badge conta quelli aperti. |
| **Avvisi** | Gli avvisi generati dalle sue regole del tasso di consumo e dalla sua policy del budget di errore. Il badge conta quelli aperti. |
| **Feed** | Cosa è successo allo SLO, come cronologia. Vedi [Feed e log di audit degli SLO](/docs/slo/feed-and-audit-logs). |
| **Monitor** | I monitor che misura, e se ognuno è stato collegato da una persona o da una regola. Solo per gli SLO di disponibilità dei monitor. |
| **Regole dei monitor** | Le regole che collegano i monitor corrispondenti. Solo per gli SLO di disponibilità dei monitor. |
| **Regole di tasso di consumo** | Le regole che generano avvisi e dichiarano incidenti quando il budget si consuma troppo in fretta. |
| **Policy del budget di errore** | Cosa il team ha concordato di fare mentre il budget di errore si esaurisce, e gli avvisi e gli incidenti che genera ogni livello della policy. Vedi [Policy del budget di errore](/docs/slo/error-budget-policy). |
| **Proprietari** | Gli utenti e i team che vengono a sapere dei suoi cambi di stato. |
| **Impostazioni** | Cosa misura, l'obiettivo, il periodo di conformità, l'orario di servizio, il calcolo dell'inattività, l'interruttore di valutazione e la scheda di archiviazione. |
| **Log di audit** | Chi ha cambiato lo SLO, le sue regole e i suoi proprietari, e quando. |
| **Elimina SLO** | Elimina lo SLO definitivamente e risolve gli avvisi e gli incidenti di tasso di consumo che aveva aperti. |

**Monitor** si trova nella sezione **Panoramica**, sotto **Panoramica**; **Regole dei monitor**, **Regole di tasso di consumo** e **Policy del budget di errore** in una sezione **Regole**; e **Proprietari**, **Impostazioni**, **Log di audit** e **Elimina SLO** in una sezione **Avanzato**. **Regole** e **Avanzato** partono chiuse, come una sezione **Sviluppatori** per gestire lo SLO dal codice: fai clic sul titolo di una sezione per aprirla.

Quando qualcosa impedisce a uno SLO di misurare, un banner in cima a ciascuna delle sue pagine dice cosa non va e rimanda alla pagina che lo risolve: vedi [Risoluzione dei problemi](#risoluzione-dei-problemi).

### La panoramica

La **Panoramica** risponde a «siamo dentro il budget?», dall'alto in basso:

- **Il riepilogo**: lo stato, una frase su cosa significa e la descrizione. Accanto ci sono **Aggiorna** e quando lo SLO è stato valutato l'ultima volta. Sotto ci sono l'obiettivo, la **Finestra di conformità** (con un indicatore di riempimento mentre una giovane finestra mobile si riempie: vedi [SLO giovani e l'indicatore di riempimento della finestra](#slo-giovani-e-lindicatore-di-riempimento-della-finestra)), il numero di monitor (o dei servizi di uno SLO di richieste) e i proprietari, con **Aggiungi proprietari** per aggiungerne uno direttamente lì.
- **I numeri principali**:
  - **SLI**: la quota di tempo buono nella finestra, e quanto è sopra o sotto l'obiettivo.
  - **Budget di errore rimasto**: una percentuale, una durata come "12 min 30 s rimasti su 43 min 12 s" (per uno SLO di richieste, un numero di richieste cattive) e una barra con un segno alla soglia a rischio. Quando il budget è superato mostra **Budget superato** e di quanto.
  - **Tasso di consumo**: con che velocità si spende il budget negli ultimi 60 minuti, il periodo usato dalla regola di consumo rapido predefinita. Diventa ambra sopra 1× e rossa, con **Soglia della regola raggiunta**, alla soglia più bassa delle regole del tasso di consumo abilitate dello SLO il cui periodo è di 6 ore o meno. Un'ora dice poco di una regola il cui periodo si misura in giorni, come **Slow leak**, quindi il confronto con una regola del genere non si fa.
  - **Autonomia del budget**: quanto dura il budget a questo ritmo. Vedi [Budget di errore](/docs/slo/error-budget#autonomia-del-budget).
- **Burn-down del budget di errore**: il budget rimanente lungo la finestra attuale. Vedi [Budget di errore](/docs/slo/error-budget#consumo-del-budget-di-errore).
- **Attività recente**: gli ultimi elementi del feed dello SLO.
- **Dettagli dello SLO**: nome, descrizione ed etichette, le sole impostazioni modificate nella panoramica.
- **Avvisi e incidenti aperti**: cosa hanno aperto adesso le regole del tasso di consumo.
- **Regole del tasso di consumo**: la soglia di ogni regola abilitata accanto al tasso di consumo attuale, per le regole il cui periodo è di 6 ore o meno, e cosa dichiara la regola.

Quando lo SLO è in un livello della sua policy del budget di errore, la **Panoramica** mostra anche quel livello e cosa il team ha concordato di fare in esso: vedi [Policy del budget di errore](/docs/slo/error-budget-policy).

La scheda **Usato da** elenca le regole di tasso di consumo e i livelli della policy del budget di errore che agiscono sullo SLO, e le dashboard che lo mostrano. Archiviare o eliminare lo SLO li dice prima: le sue regole e i suoi livelli vengono eliminati con esso.

### Impostazioni

La pagina **Impostazioni** raccoglie come misura uno SLO, una scheda per ciascuna cosa:

| Scheda | Cosa cambi | Da sapere |
| --- | --- | --- |
| **Cosa misura** | **Cosa misura**, **Servizi**, **Soglia di latenza (ms)**, **Filtro delle richieste** e **Metrica**, con **Modifica cosa misura**. | Dopo una modifica, uno SLO di richieste riconta le sue richieste dall'inizio. |
| **Obiettivo** | **Obiettivo (%)** e **Soglia a rischio (%)**, con **Modifica l'obiettivo**. | Mostra l'inattività che l'obiettivo consente, per esempio «43 min 12 s di downtime per finestra di 30 giorni». |
| **Periodo di conformità** | **Tipo di finestra**, **Finestra (giorni)** e **Fuso orario**, con **Modifica il periodo**. | Le regole del tasso di consumo mantengono le loro soglie quando cambia la finestra, quindi rivedile dopo. |
| **Orario di servizio** | Quali ore contano, il loro **Fuso orario dell'orario di servizio** e le **Festività** che non contano, con **Modifica orario di servizio**. | 24 ore su 24 finché non lo cambi. Vedi [Orario di servizio](#orario-di-servizio). |
| **Calcolo del downtime** | **Modalità multi-monitor** e **Stati del monitor per i tempi di inattività**, con **Modifica il calcolo del downtime**. | Solo per gli SLO di disponibilità dei monitor. Senza stati si contano tutti gli stati non operativi, compresi quelli aggiunti dopo. |
| **Valutazione** | L'interruttore **Valuta questo SLO**, che salva appena lo sposti. | Disattivarlo chiede conferma, perché risolve anche gli avvisi e gli incidenti di tasso di consumo aperti dello SLO. |
| **Archivia: SLO** | **Archivia** o **Annulla archiviazione**. | Vedi [Archiviare uno SLO](#archiviare-uno-slo). |

Dopo una modifica a cosa misura, all'obiettivo, al periodo, all'orario di servizio o al calcolo dell'inattività, OneUptime rivaluta lo SLO all'esecuzione successiva.

### Il report mensile

Il **Report mensile** mostra come è andato lo SLO in ogni mese di calendario degli ultimi **3 mesi**, **6 mesi**, **9 mesi** o **12 mesi**, o di un anno solare. Ogni mese mostra il suo SLI, la sua inattività (per uno SLO delle richieste, le richieste non riuscite o lente; per uno SLO di metrica, gli eventi problematici), la quota del suo budget di errore che ha usato e il suo risultato:

| Risultato | Cosa significa |
| --- | --- |
| Soddisfatto | Il mese è concluso e il suo SLI ha raggiunto l'obiettivo. |
| Non raggiunto | Il mese è concluso e non ha raggiunto l'obiettivo, oppure il mese è in corso e ha già più inattività di quanta ne consenta l'intero mese. |
| In linea | Il mese è in corso e il suo SLI finora raggiunge l'obiettivo. |
| Sotto l'obiettivo | Il mese è in corso e il suo SLI finora è sotto l'obiettivo. |
| Nessun dato | Quel mese non è stato misurato nulla. |

La riga **Totale** misura l'intero periodo come uno solo. Uno SLO con più monitor ha anche una tabella **Per monitor**: lo SLI di ciascun monitor in ogni mese, con per primo il monitor che è costato di più allo SLO. **Scarica CSV** salva il report in un file per un foglio di calcolo.

Per il report non viene salvato nient'altro. Ogni mese viene calcolato dalla cronologia degli stati dei monitor quando lo apri, con i monitor, gli stati di inattività e l'obiettivo dello SLO come sono adesso, quindi risale anche a prima della creazione dello SLO. I mesi di uno SLO delle richieste derivano dalle richieste che OneUptime ha contato per esso, e quelli di uno SLO di metrica dagli eventi della sua metrica, conservati per 400 giorni. I mesi seguono il fuso orario dello SLO, o UTC se non ne ha uno. Per uno SLO con [orario di servizio](#orario-di-servizio) in ogni mese conta solo quello, e la pagina e il file dicono qual è.

L'API risponde con lo stesso report:

```bash
curl -sS "https://oneuptime.com/api/service-level-objective/<slo-id>/monthly-report?months=12" \
  -H "ApiKey: $ONEUPTIME_API_KEY"
```

Chiedi con `months` da 1 a 24 mesi che terminano con il mese corrente, o un anno solare con `year`, ad esempio `year=2025`. Per uno SLO con orario di servizio lo dice anche la risposta, con `serviceHours` e `serviceHoursTimezone`, e con `serviceHoursExceptHolidays` quando le festività sono escluse.

## Archiviare uno SLO

Archivia uno SLO che non misuri più ma vuoi conservare, come un servizio dismesso o l'obiettivo dell'anno scorso. Archivialo da **Impostazioni** → **Archivia: SLO**, oppure seleziona degli SLO nell'elenco e scegli **Archivia**.

Uno SLO archiviato:

- è nascosto dall'elenco degli SLO, dai suoi riquadri di stato e dai selettori ed elenchi di SLO delle dashboard;
- non viene valutato: i suoi numeri restano quelli dell'ultima valutazione, le sue regole del tasso di consumo non scattano e non invia metriche;
- ha i suoi avvisi e incidenti di tasso di consumo aperti risolti;
- conserva impostazioni, cronologia, regole e proprietari. Le sue regole dei monitor tengono aggiornato l'elenco dei monitor, così riprende con i monitor giusti.

Gli SLO archiviati sono elencati nella pagina **Archiviato**, in **Avanzato** nel menu laterale dell'elenco degli SLO. Selezionali lì e scegli **Annulla archiviazione** per riportarli indietro: vengono valutati di nuovo all'esecuzione successiva, con SLI e budget ricalcolati dalla cronologia dei loro monitor.

Archiviare e disattivare la valutazione sono interruttori separati. Uno SLO disattivato prima di essere archiviato resta disattivato quando annulli l'archiviazione: riattivalo con **Attiva la valutazione** nel suo banner, oppure con **Valuta questo SLO** in **Impostazioni** → **Valutazione**.

| Vuoi | Fai questo |
| --- | --- |
| Smettere di misurare per un po', tenendolo nell'elenco | Disattiva la valutazione |
| Ritirarlo, ma tenere la sua cronologia e le impostazioni | Archivialo |
| Toglierlo per sempre | Eliminalo |

## Gli SLO su avvisi, incidenti e monitor

Ogni avviso e incidente creato da una regola del tasso di consumo è collegato al suo SLO:

- La pagina dell'avviso o dell'incidente elenca lo SLO in **Risorse interessate**, con un link.
- Gli elenchi di avvisi e incidenti mostrano lo SLO tra le risorse interessate, e il filtro **Risorse interessate** limita un elenco a uno SLO.
- Le pagine **Avvisi** e **Incidenti** dello SLO li elencano, e i loro badge nel menu laterale contano quelli aperti.

OneUptime crea questo collegamento quando una regola crea l'avviso o l'incidente; non puoi aggiungerlo a mano, e modificare l'avviso o l'incidente non lo rimuove mai.

Anche il menu laterale di un monitor ha una pagina **SLOs**: gli SLO che misurano quel monitor, così sai quali obiettivi dipendono da lui prima di metterlo in pausa o cambiarlo.

## SLO giovani e l'indicatore di riempimento della finestra

Uno SLO con finestra mobile più giovane della sua finestra si misura sui dati che esistono finora: uno SLO di 30 giorni creato ieri ha un giorno di dati. Il suo budget di errore parte piccolo e cresce man mano che la finestra si riempie, quindi i suoi primi numeri si muovono più di quanto faranno dopo.

Finché è così, la **Panoramica** lo dice: il riepilogo mostra un indicatore **Finestra piena al 23%** (**Finestra piena per meno dell'1%** il primo giorno), e il riquadro **Budget di errore rimasto** lo ripete sotto il suo numero. Entrambi spariscono quando la finestra è piena. Gli SLO a mese di calendario non li mostrano mai, perché il loro budget copre tutto il mese fin dal primo giorno, e nemmeno gli SLO in modalità **Media dei secondi dei monitor**, il cui budget si conta su tutti i monitor. Uno SLO di richieste li mostra finché OneUptime sta ancora contando le richieste più vecchie dei suoi servizi: vedi [SLO di richieste e latenza](/docs/slo/request-slos#come-si-contano-le-richieste). Uno SLO con [orario di servizio](#orario-di-servizio) non mostra nessuno dei due.

## Risoluzione dei problemi

Un banner in cima alle pagine dello SLO dice cosa gli impedisce di misurare:

| Banner | Cosa significa | Cosa fare |
| --- | --- | --- |
| **Nessun monitor collegato** | Lo SLO non ha monitor, quindi non c'è niente da misurare. | Collega dei monitor o crea una regola dei monitor. |
| **In attesa della valutazione dello SLO** | Ci sono monitor collegati, ma l'ultima valutazione non aveva dati di stato da loro. | Controlla che i monitor vengano verificati. I numeri compaiono dopo la prossima valutazione con dati. |
| **In attesa del primo controllo** | Ci sono monitor collegati, ma nessuno li ha ancora controllati: un monitor creato un minuto fa, o una sonda self-hosted non connessa. | Niente: lo SLO viene misurato a partire dal loro primo controllo. Se non arriva, apri i monitor per vedere perché. |
| **In attesa dell'orario di servizio** | Durante l'[orario di servizio](#orario-di-servizio) dello SLO non è stato ancora misurato nulla: per esempio, è stato creato dopo la sua fine per quel giorno. | Niente: viene misurato a partire dal successivo. |
| **La misurazione è in pausa** | Ogni monitor che misura è archiviato o ha il monitoraggio attivo disattivato. | Riattiva il monitoraggio di almeno un monitor, oppure aspetta la fine della manutenzione. |
| **L'obiettivo è fuori intervallo** | L'obiettivo non è maggiore di 0 e minore di 100. | Imposta un obiettivo come 99,9 in **Impostazioni** → **Obiettivo**. |
| **Questo SLO è disabilitato** | La valutazione è disattivata. | Fai clic su **Attiva la valutazione**. |
| **Questo SLO è archiviato** | Lo SLO è archiviato. | Annulla l'archiviazione in **Impostazioni**. |
| **Non ancora valutato** | Lo SLO è appena stato creato. | Aspetta la prima valutazione, al massimo qualche minuto. |
| **Nessun servizio scelto** | Uno SLO di richieste non ha servizi, quindi non ha richieste da contare. | Scegli i suoi servizi in **Impostazioni** → **Cosa misura**. |
| **Nessuna soglia di latenza** | Uno SLO di latenza delle richieste non ha una soglia, quindi nessuna richiesta può contare come abbastanza veloce. | Imposta la **Soglia di latenza (ms)** in **Impostazioni** → **Cosa misura**. |
| **In attesa di richieste** | Nessuno dei servizi di uno SLO di richieste ha ancora servito una richiesta nella sua finestra. | Controlla che i servizi inviino tracce a OneUptime. I numeri compaiono dopo la prossima valutazione che conta una richiesta. |
| **Nessuna metrica da contare** | Uno SLO di metrica non ha una metrica che possa contare: non ne è stata scelta nessuna, oppure manca come distinguere i suoi eventi buoni. | Scegli la metrica, e la sua condizione o il suo valore per gli eventi buoni, in **Impostazioni** → **Cosa misura**. |
| **In attesa della sua metrica** | Nessuno dei servizi di uno SLO di metrica ha ancora inviato un evento della sua metrica nella sua finestra. | Controlla che i servizi inviino la metrica a OneUptime, con il nome che lo SLO conta. I numeri compaiono dopo la prossima valutazione che conta un evento. |

## Passi successivi

:::cards
- [Monitor e regole dei monitor](/docs/slo/monitor-rules): Collega i monitor a mano o con le regole.
- [SLO di richieste e latenza](/docs/slo/request-slos): Misura le richieste di un servizio dalle sue tracce.
- [Budget di errore](/docs/slo/error-budget): Il calcolo del budget, l'autonomia e come torna il budget.
- [Controlli dei rilasci](/docs/slo/release-checks): Fai il rollback di un rilascio che consuma il budget di errore.
:::
