# Policy di reperibilità

Una policy di reperibilità decide chi viene avvisato per un incidente o un avviso, e chi è il prossimo se nessuno riconosce. Le sue regole di escalation sono i suoi livelli, e a eseguirla sono gli incidenti, gli avvisi e gli episodi che la usano. Questa pagina spiega come creare una policy, che cosa la esegue, che cosa mostrano le sue pagine e come viene registrata ogni esecuzione.

:::cards
- [Creare una policy](#creare-una-policy): Un nome, e chi viene avvisato per primo.
- [Che cosa esegue una policy](#che-cosa-esegue-una-policy): Regole, modelli, monitor, chat e voi stessi.
- [Log di esecuzione](#log-di-esecuzione): Ogni esecuzione, regola per regola, e perché si è fermata.
- [Archiviare o eliminare una policy](#archiviare-o-eliminare-una-policy): Togliere una policy dal servizio.
:::

## Creare una policy

:::steps
1. Andate in **Reperibilità → Policy di reperibilità** e fate clic su **Crea policy di reperibilità**.
2. Inserite un **Nome**, per esempio «Pagamenti primaria». Un nome già usato da un'altra policy del progetto, anche archiviata, viene rifiutato, comunque siano scritte maiuscole, minuscole e spazi, così ogni selettore distingue le policy tra loro.
3. In **Chi viene avvisato per primo?**, fate clic su **Aggiungi destinatario** e scegliete le pianificazioni di reperibilità, i team e le persone da avvisare per primi.
4. Fate clic su **Crea policy di reperibilità**. La policy si apre sulla sua pagina **Regole di escalation**, con **Level 1** già al suo posto.
:::

**Chi viene avvisato per primo?** è facoltativo, e viene chiesto solo a chi può aggiungere regole di escalation: se resta vuoto, la policy non avvisa nessuno finché non ha una regola. **Descrizione** ed **Etichette** si trovano in **Altri campi**. Per aggiungere i livelli successivi, vedi [Regole di escalation](/docs/on-call/escalation-rules).

Il modulo chiede anche **Attivarla per ogni nuovo incidente e ogni nuovo avviso** a chi può aggiungere regole di reperibilità. Aggiunge una regola in **Incidenti → Regole → Regole di reperibilità** e una in **Avvisi → Regole → Regole di reperibilità**, che corrispondono a tutto ed eseguono questa policy. È attivo all'inizio per la prima policy di un progetto, finché il progetto non ha né una policy di reperibilità né una regola di reperibilità, e disattivato per le successive: attivare due policy per ogni nuovo incidente e ogni nuovo avviso è una scelta da fare. Se resta disattivato, la policy non chiama nessuno finché una regola, un monitor o una persona non la esegue.

![La spiegazione dell'elenco «Policy di reperibilità» vuoto, con «Configurazione guidata» evidenziato](screen:on-call-policies-guided-setup)

Per farvi guidare passo dopo passo, dal telefono fino a una chiamata di prova, fate clic su **Configurazione guidata**: nell'elenco vuoto **Policy di reperibilità** o in **Come funziona**. Vedi [Essere avvisati per chiamata, SMS o push](/docs/guides/paging).

L'elenco **Policy di reperibilità** mostra per ogni policy **Nome**, **Chiamati per primi**, **Descrizione**, **Etichette** e **Proprietari**. **Chiamati per primi** indica chi viene avvisato dalla prima regola di escalation della policy: le sue pianificazioni, ciascuna con chi vi è reperibile in questo momento, i suoi team e le persone che nomina, oppure **Nessuna regola di escalation** o **Nessun destinatario** quando non avvisa nessuno. Selezionate delle policy per **Aggiungi etichette**, **Rimuovi etichette**, **Aggiungi proprietario**, **Rimuovi proprietario**, **Archivia**, **Esporta JSON** o per eliminarle. **Importa JSON** crea policy da un'esportazione: un'esportazione contiene le impostazioni proprie di una policy, non le sue regole di escalation né i suoi proprietari. Una policy che ha lo stesso nome di un'altra policy, da prima che i nomi dovessero essere diversi, è contrassegnata con **Stesso nome di un'altra policy**, e l'elenco indica quante sono: confrontate le loro regole di escalation, poi rinominatene una con **Rinomina** nella sua riga.

## Che cosa esegue una policy

Una policy non avvisa nessuno finché qualcosa non la esegue. Ogni incidente, avviso ed episodio esegue le policy che ha appena viene creato:

| Che cosa | Come aggiunge la policy | Per saperne di più |
| --- | --- | --- |
| Il record stesso | Il campo **Policy di reperibilità** alla creazione di un incidente o di un avviso, un modello di incidente, o la sezione chiusa **Reperibilità** nei criteri di un monitor | [Dichiarare un incidente](/docs/incidents/declaring-incidents) |
| Regole di reperibilità | **Incidenti → Regole → Regole di reperibilità** e **Avvisi → Regole → Regole di reperibilità** aggiungono le policy di ogni regola che corrisponde | [Regole di reperibilità degli incidenti](/docs/incidents/settings#regole-di-reperibilità-degli-incidenti) |
| Regole di raggruppamento | Una regola di raggruppamento esegue le sue policy quando apre o riapre un episodio | [Episodi di avvisi e regole di raggruppamento](/docs/alerts/episodes) |
| A mano | **Esegui policy di reperibilità**, su un feed, o su un messaggio di Slack o Microsoft Teams | [Il feed dell'incidente](/docs/incidents/notes-owners-and-feed#il-feed-dellincidente) |
| Chat e flussi di lavoro | `/oneuptime page` in Slack o Microsoft Teams, e il passo **Page an On-Call Policy** di un flusso di lavoro | [Paging](/docs/workflows/components#paging) |

Una policy che più regole aggiungono viene eseguita una sola volta. Una gravità non esegue mai una policy da sola: lo fa una regola di reperibilità che corrisponde a quella gravità. Un incidente o un avviso creato già riconosciuto o risolto non esegue nessuna delle sue policy. Una regola di reperibilità impostata su **Solo durante l'orario di lavoro** fa attendere le policy che aggiunge finché quell'orario non inizia.

## Le pagine di una policy

Aprite una policy dall'elenco. Il suo menu laterale contiene tutto ciò che la riguarda:

| Sezione | Pagine |
| --- | --- |
| **Base** | **Panoramica**, **Regole di escalation** e **Proprietari** |
| **Log** | **Log di esecuzione** e **Log di notifica** |
| **Sviluppatori** | **Terraform**, **Crossplane**, **API**, **CLI** e **Assistenti IA** |
| **Avanzato** | **Sostituzioni utente**, **Campi personalizzati**, **Impostazioni**, **Log di audit** ed **Elimina policy** |

**Base** è aperta; le altre sezioni partono chiuse finché non ci fate clic.

- **Panoramica** mostra i **Dettagli della policy di reperibilità**, poi **La policy in breve**: quanti livelli e destinatari ha la policy, quanto manca al suo ultimo livello e quante volte si ripete. **Prontezza dei destinatari** dice se ogni persona che può avvisare è raggiungibile adesso, e **Feed della policy di reperibilità** elenca che cosa è cambiato: persone, team e pianificazioni aggiunti o rimossi, sostituzioni e passaggi di consegne, e una regola di reperibilità che la attiva in altri orari da quando l'aggiornamento di OneUptime ha spostato l'orario di lavoro della regola nei giorni che indica. Le sue regole per Slack, Microsoft Teams, Mattermost e Matrix li pubblicano nei tuoi canali, un cambio turno in una riga: vedi [Messaggi di reperibilità](/docs/workspace-connections/slack#messaggi-di-reperibilità).
- I **Proprietari** sono le persone e i team responsabili della policy. Quando un avviso che invia non trova una regola per qualcuno, o non può essere consegnato, ricevono un'e-mail; una policy senza proprietari scrive invece ai Proprietari del progetto.
- **Log di notifica** elenca ogni messaggio che la policy ha inviato, con una scheda per canale.
- **Sostituzioni utente** sostituisce persone solo in questa policy. Vedi [Sostituzioni utente](/docs/on-call/user-overrides).
- **Impostazioni** contiene **Esporta: Policy di reperibilità** e la scheda che archivia la policy.

**Cosa attiva questa policy**, nella **Panoramica**, elenca le regole di reperibilità, i monitor i cui criteri attivano la policy, i modelli e le altre regole che la attivano, e i flussi di lavoro che lo fanno, ciascuno con un link. Una regola disattivata mostra **Disattivato**. Se nulla attiva la policy, la scheda lo dice: non chiama nessuno finché qualcosa non la attiva. Eliminare o archiviare la policy lo dice prima. Ciò che non puoi aprire viene contato, non nominato.

## Ripetere una policy

Quando l'attesa dell'ultimo livello scade senza che nessuno riconosca, una policy si ferma, a meno che non si ripeta. Per scegliere, aprite la pagina **Regole di escalation** della policy e fate clic su **Modifica** nella scheda **Criterio di ripetizione** sotto le regole. **Modifica criterio di ripetizione** chiede **Se nessuno riconosce dopo l'ultimo livello**:

| Risposta | Che cosa fa |
| --- | --- |
| **Interrompi gli avvisi** | Nessuno viene avvisato di nuovo, quindi la policy viene eseguita una sola volta. Una nuova policy parte con questa risposta. |
| **Ricomincia da Level 1** | Ogni livello viene avvisato di nuovo, in ordine. **Quante volte ancora?** dice quante volte: 1 o più. |

Una policy che ricomincia altre tre volte percorre i suoi livelli quattro volte in tutto. Un giro in cui nessun livello aveva qualcuno da avvisare non viene ripetuto: un altro non avviserebbe nessuno, quindi la policy si ferma. La riga **Dopo l'ultimo livello** della scheda dice che cosa fa la policy, e **La policy in breve** nella **Panoramica** dice la stessa cosa a parole.

## Avvisare di nuovo se non è risolto

Il riconoscimento interrompe definitivamente gli avvisi di una policy, anche se poi nessuno risolve l'incidente o l'avviso. Una policy può invece avvisare di nuovo: aprite la sua pagina **Regole di escalation**, aprite **Altre impostazioni** in fondo e fate clic su **Modifica** nella scheda **Timeout dopo il riconoscimento**. **Modifica timeout dopo il riconoscimento** chiede **Se è riconosciuto ma non risolto**:

| Risposta | Che cosa fa |
| --- | --- |
| **Non avvisare di nuovo** | Il riconoscimento interrompe gli avvisi definitivamente. Una nuova policy parte con questa risposta. |
| **Avvisa di nuovo** | Avvisa chi l'ha riconosciuto e chi è reperibile ora. **Dopo quanti minuti?** indica quando: da 5 a 1440, 30 all'inizio. |

I minuti si contano da ogni riconoscimento, e una policy avvisa di nuovo al massimo 5 volte per uno stesso incidente, avviso o episodio. Un nuovo avviso parte dal livello che stava avvisando al momento del riconoscimento, avvisa chi è reperibile ora a quel livello e prosegue per i livelli come la prima esecuzione. L'incidente o l'avviso resta riconosciuto: il nuovo avviso è un'esecuzione a sé, nel suo feed e nei log di esecuzione della policy, dove il suo **Stato** dice «Avvisato di nuovo (1 di 5)».

Chi viene avvisato di nuovo lo riconosce dal suo messaggio, o con **Riconosci di nuovo** nella pagina dell'incidente o dell'avviso, e i minuti ripartono; **Escala** lo passa al livello successivo. Risolvere o eliminare l'incidente o l'avviso, archiviare o eliminare la policy, o scegliere **Non avvisare di nuovo** lo ferma. La riga **Dopo un riconoscimento** della scheda dice che cosa fa la policy, e **Altre impostazioni** mostra i minuti mentre è chiusa. **La policy in breve** nella **Panoramica** ed **Riepilogo dell'escalation** dicono la stessa cosa a parole.

## Dare un ruolo dell'incidente alle persone avvisate

I **Ruoli incidente** di un incidente dicono chi ci lavora. Una policy può elencarvi le persone che avvisa: aprite la sua pagina **Regole di escalation**, aprite **Altre impostazioni** in fondo e fate clic su **Modifica** nella scheda **Ruolo dell'incidente**. **Modifica ruolo dell'incidente** chiede un **Ruolo**: uno dei ruoli dell'incidente del vostro progetto, oppure **Nessun ruolo**, da cui parte ogni policy.

Tutte le persone che la policy avvisa poi riguardo a un incidente o a un episodio di incidenti ricevono quel ruolo, a ogni livello e ogni volta che avvisa di nuovo, purché siano membri del progetto. Chi viene avvisato come osservatore non lo riceve. Chi ha già il ruolo lo mantiene così com'è, e un ruolo per una sola persona, come **Comandante dell'incidente**, va alla prima persona avvisata finché nessuno lo ha. Il feed dell'incidente nomina la policy che l'ha aggiunta, e non riceve alcun messaggio a parte sul ruolo: il suo avviso le ha già comunicato l'incidente.

Così la persona reperibile del team che possiede un servizio compare negli incidenti di quel servizio. Create un ruolo come «Responsabile del servizio» in **Incidenti → Impostazioni → Campi e flusso di lavoro → Ruoli incidente**, sceglietelo nella policy che avvisa il team pagamenti e fate eseguire quella policy ai monitor dei pagamenti, dai loro criteri o da una regola di reperibilità. Chi è reperibile per i pagamenti compare allora come «Responsabile del servizio» dell'incidente, e chi ne cambia per primo lo stato, riconoscendolo, diventa comunque il suo **Comandante dell'incidente**, anche se una policy gli ha dato un altro ruolo avvisandolo.

La riga **Ruolo delle persone avvisate** della scheda dice quale ruolo dà la policy, e **Altre impostazioni** lo nomina finché è chiusa. Archiviare il ruolo non impedisce alla policy di darlo, e la finestra di archiviazione del ruolo conta la policy tra ciò che lo usa: scegliete **Nessun ruolo** per smettere. Eliminare il ruolo riporta la policy a **Nessun ruolo**.

## Quando avvisano più policy

Un incidente, un avviso o un episodio esegue ognuna delle sue policy per conto suo, nello stesso momento.

- Chi è reperibile in due di esse viene avvisato una volta sola. Quando il livello di una policy raggiunge qualcuno che un'altra policy sta già avvisando al riguardo, non lo avvisa di nuovo: il suo log di esecuzione lo mostra come **Già chiamato**, e il feed dell'incidente e il messaggio di Slack e Microsoft Teams della policy nominano la policy che lo sta avvisando. Il livello attende comunque i suoi minuti prima di passare al livello successivo, come fa per chiunque abbia avvisato. Rispondere a quell'unico avviso vale per entrambe le policy. All'interno di una policy, chi viene nominato due volte da un livello, di persona e tramite un team o una pianificazione, viene avvisato una volta sola.
- Conta anche un avviso mandato direttamente alle persone. Quando il livello di una policy raggiunge qualcuno che un avviso da Slack o Microsoft Teams, o il blocco di chiamata di un flusso di lavoro, sta già avvisando al riguardo, non lo avvisa di nuovo: il suo log di esecuzione nomina chi ha mandato quell'avviso, o il flusso di lavoro. Neanche il blocco di chiamata di un flusso di lavoro avvisa di nuovo chi viene già avvisato da una policy o da un altro avviso.
- Riconoscere l'incidente o l'avviso ferma entro un minuto tutte le policy in esecuzione per esso, ovunque venga riconosciuto: da qualsiasi avviso che lo riguarda, nella sua pagina, nell'app mobile, o in Slack o Microsoft Teams. Nessun livello successivo viene avvisato, e nessuna chiamata o SMS ancora in attesa viene inviato. Le notifiche già inviate restano inviate.

Nessuno perde un avviso per essere stato avvisato una volta sola. Quell'unico avviso può finire senza risposta: la persona lo escala da uno dei suoi messaggi, il che escala solo quell'avviso, l'avviso non può essere inviato, oppure si ferma. Allora l'altra policy, o il blocco del flusso di lavoro, avvisa da sé quella persona entro un minuto, senza inviare di nuovo ciò che l'ha già raggiunta. **Escala** nella pagina dell'incidente o nell'app mobile escala entrambe. Un nuovo avviso, una policy avviata a mano e un avviso che qualcuno ha mandato da Slack o Microsoft Teams avvisano sempre da sé le proprie persone, anche chi viene già avvisato da un'altra policy. L'avviso a un osservatore e quello a un destinatario non vengono mai uniti.

Alcuni avvisi continuano dopo il riconoscimento, finché non risponde qualcuno che hanno avvisato o finché non viene risolto: un nuovo avviso, un avviso agli osservatori, un avviso che qualcuno ha mandato a delle persone da Slack o Microsoft Teams, e una policy avviata a mano.

Una policy avviata a mano è una policy avviata con **Esegui policy di reperibilità**, o da un avviso da Slack o Microsoft Teams che la nomina. Avvisa livello per livello come qualsiasi esecuzione, chiamate e notifiche push ripetute comprese, e il riconoscimento dell'incidente da parte di qualcun altro non la ferma: è così che si avvisa un altro team per un incidente di cui qualcuno si sta già occupando. Chi ha ricevuto il suo avviso risponde dal messaggio dell'avviso, con una chiamata o un SMS, o riconoscendo personalmente l'incidente; una volta riconosciuto l'incidente, la sua pagina gli offre **Riconosci di nuovo**. **Escala** la passa al livello successivo. Su un incidente, un avviso o un episodio risolto non viene avviato nulla, e vi viene detto perché: la dashboard disattiva **Esegui policy di reperibilità** e ne mostra il motivo. Le sue notifiche dicono chi ha avviato quale policy, e riportano il messaggio inviato con un avviso da Slack o Microsoft Teams.

## Limitare SMS e chiamate in una tempesta di avvisi

Quando si guasta qualcosa che molti servizi condividono, centinaia di avvisi possono raggiungere la stessa persona in pochi minuti, ciascuno con un SMS e una chiamata propri. Un proprietario o un amministratore del progetto può dire quanti bastano: aprite **Reperibilità → Impostazioni → Limiti di SMS e chiamate** e attivate **Limita gli SMS e le chiamate a una stessa persona**. È disattivato finché qualcuno non lo attiva, e parte con queste impostazioni:

| Impostazione | Parte da | Che cosa decide |
| --- | --- | --- |
| **SMS** | 10 | Quanti SMS le chiamate di reperibilità del progetto inviano a una persona nella finestra temporale, al massimo 100. |
| **Chiamate telefoniche** | 5 | Quante chiamate riceve, contate a parte, al massimo 100. |
| **Finestra temporale** | 5 minuti | In quanto tempo vengono contati, al massimo 30 minuti. È anche, all'incirca, il massimo che una chiamata di reperibilità trattenuta attende il suo riepilogo. |
| **Gravità che passano sempre** | La più grave degli incidenti e quella degli avvisi | Le chiamate di reperibilità di queste gravità non vengono mai trattenute, non importa quante siano. Una già trattenuta parte da sola non appena il suo incidente o avviso passa a una di esse. |

Gli SMS e le chiamate successivi vengono trattenuti, e nulla va perso:

- **Al loro posto parte un unico riepilogo**, sullo stesso canale, per esempio «Altri 12 avvisi negli ultimi 5 minuti.», con un link ai **Log di reperibilità** della persona se è un SMS. Poi tutto torna normale. Quando tutto ciò che è stato trattenuto riguarda un solo incidente o avviso, parte invece la sua chiamata di reperibilità, che si può riconoscere come sempre.
- **Tutto il resto continua**: notifiche push, email e messaggi di chat partono subito, il livello successivo viene avvisato quando scade l'attesa di questo, e riconoscere ed eseguire l'escalation funzionano come sempre.
- **Nessuno viene svegliato per ciò di cui qualcuno si è già occupato**: quando qualcuno ha riconosciuto o risolto tutti gli incidenti e gli avvisi le cui chiamate erano state trattenute, non parte alcun riepilogo. Altrimenti li conta tutti, anche quelli che si sono risolti da soli.
- **Il riepilogo segue la persona**: va al numero che ha in quel momento, o per email se non ne ha più, e viene ritentato se non è stato possibile inviarlo.

Una chiamata di reperibilità trattenuta compare come **Trattenuto**, e poi come **Inviato in un riepilogo**, nei **Log di reperibilità** della persona e nei [log di notifica](/docs/notifications/notification-logs), con il momento in cui il suo riepilogo parte o è partito e quante ne raccoglieva. Nella **Cronologia di esecuzione**, la riga della persona dice **SMS trattenuto** o **Chiamata trattenuta**.

Le prove, e le chiamate di reperibilità che qualcuno invia a mano, non vengono mai trattenute. Quando OneUptime non può sapere quanti messaggi ha ricevuto una persona, la chiamata di reperibilità parte. Le novità sugli elementi di cui si è proprietari e i messaggi agli iscritti non contano e non vengono trattenuti.

> [!TIP]
> Un nuovo progetto ha due gravità per gli avvisi, **Alto** e **Basso**, quindi gli avvisi di gravità Alto passano sempre. Se la maggior parte dei vostri avvisi è di gravità Alto, toglietela da **Gravità che passano sempre**, così che venga trattenuta anche una loro tempesta.

Nell'API, queste impostazioni sono i campi `limitOnCallSmsAndCalls`, `onCallSmsLimit`, `onCallPhoneCallLimit`, `onCallLimitMinutes` e `onCallLimitExemptSeverityIds` del progetto.

## Testare una policy

**Testa questa policy**, nelle regole di escalation di una policy, chiama il suo primo livello come test, senza alcun incidente dietro: ogni messaggio dice TEST, e nessuna pagina di stato, nessun iscritto e nessun canale viene informato. Attiva **Percorri ogni livello di escalation** per chiamare ogni livello a turno, a non più di 2 minuti l'uno dall'altro, finché qualcuno non lo riconosce. In **Gravità**, scegli che cosa rappresenta il test: un incidente, un episodio di incidente, un avviso o un episodio di avviso, con una delle sue gravità. Raggiunge ogni persona come dice il suo **Come contattarmi** per quel caso. Prima di inviare qualsiasi cosa, la finestra di dialogo elenca chi chiama il test e come, e quanto costa su OneUptime Cloud.

**Invia chiamata di test** resta disattivato finché il test non raggiungerebbe nessuno: ogni persona che chiama ha disattivato quella gravità, non ha alcuna regola per essa né nulla su cui ripiegare, oppure ha solo metodi non verificati o disattivati nel progetto. Una riga sotto l'elenco spiega perché. Quando si può raggiungere solo un livello successivo, la riga offre **Percorri ogni livello di escalation** con un clic.

Chi viene chiamato riconosce il test da uno qualsiasi dei suoi messaggi: il link di un'email, di un SMS o di un messaggio di chat, l'1 di una chiamata, o la sua notifica push nell'app OneUptime On-Call, nelle versioni successive alla 1.6.0. Una policy può essere testata una volta ogni 5 minuti, e un progetto invia al massimo 20 test all'ora. Anche una persona ne invia al massimo 20 all'ora, in tutti i suoi progetti insieme, e contano pure gli SMS e le chiamate di prova inviati dalle impostazioni.

### Fare un'esercitazione su un monitor

**Fai un'esercitazione**, sulla scheda **Quando va giù** di un monitor, prova uno dei suoi guasti: un incidente o un avviso che apre uno dei suoi criteri, oppure l'incidente che una regola di incidente degli avvisi dichiara da un tale avviso. Testa ogni policy di reperibilità che quel guasto chiamerebbe, ognuna come la testa **Testa questa policy**, e non accade nulla di pubblico: non viene creato alcun incidente né avviso, e nessuna pagina di stato, nessun iscritto e nessun canale viene informato. Quando una regola di raggruppamento apre un episodio per quell'incidente o quell'avviso, vengono testate anche le policy dell'episodio. Una che solo l'episodio chiama segue ciò che il **Come contattarmi** di ogni persona dice per gli episodi, e la finestra di dialogo lo indica. Prima di inviare qualsiasi cosa, la finestra di dialogo nomina il guasto, ogni policy e chi quella policy chiama ora. Per un incidente dichiarato, nomina anche la regola e per quanto tempo l'avviso resta aperto prima: l'esercitazione testa subito le policy dell'incidente, senza quell'attesa.

Un'esercitazione chiama il primo livello di ogni policy. In **Altri campi**, attiva **Percorri ogni livello di escalation** per chiamare a turno i livelli di ogni policy, a non più di 2 minuti l'uno dall'altro, finché qualcuno non riconosce: la finestra di dialogo elenca allora ogni livello che ogni policy raggiunge, e quanto costa al massimo il percorso. Quando nessuno ai primi livelli è raggiungibile ma un livello successivo sì, la riga sotto l'elenco offre **Percorri ogni livello di escalation** con un clic.

**Avvia esercitazione** resta disattivato finché una di quelle policy è una che non puoi testare, perché non puoi modificarla, o finché nessuna delle persone che chiamano può essere raggiunta. Ogni policy di un'esercitazione conta come un test a sé: una policy testata negli ultimi 5 minuti blocca tutta l'esercitazione, e un'esercitazione di tre policy occupa tre dei 20 test all'ora del progetto, e tre dei vostri 20.

Chiusa la finestra di dialogo, **Ultima esercitazione** sulla scheda dice quale guasto ha provato l'ultima esercitazione del monitor, quando e da chi è stata avviata, e quanti dei suoi test sono stati riconosciuti. **Mostra dettagli** elenca il test di ogni policy: se è stato riconosciuto, da chi, con quale mezzo e in quanto tempo. Ogni test resta nei log di esecuzione della sua policy, segnato come esercitazione del monitor. I risultati di un'esercitazione li vede chi può leggere il monitor e ognuno di quei log di esecuzione.

## Log di esecuzione

Ogni volta che una policy viene eseguita, scrive un log di esecuzione, e il log attraversa i suoi stati man mano che l'esecuzione prosegue:

```mermaid title="Un'esecuzione di una policy, dall'inizio alla fine"
flowchart TB
    start["La policy viene eseguita"] --> rule["La regola di escalation<br/>successiva avvisa"]
    rule --> ack{"Riconosciuto<br/>in tempo?"}
    ack -->|"Sì"| done["Gli avvisi si fermano"]
    ack -->|"No"| last{"Era l'ultima<br/>regola?"}
    last -->|"No"| rule
    last -->|"Sì"| again{"Resta una<br/>ripetizione?"}
    again -->|"Sì"| rule
    again -->|"No"| ended["L'esecuzione finisce"]
```

| Stato | Che cosa significa |
| --- | --- |
| **In attesa** | Una regola di reperibilità impostata su **Solo durante l'orario di lavoro** fa attendere l'esecuzione finché quell'orario non inizia: dice quando iniziano le chiamate, e fino ad allora non chiama nessuno. Termina senza chiamare se l'incidente o l'avviso viene riconosciuto o risolto prima. Inizia a chiamare in quel momento se l'incidente o l'avviso cambia e ora corrisponde a una regola di reperibilità che chiama subito. Un'esecuzione che ha passato tutte le regole di escalation senza raggiungere nessuno mentre una pianificazione che chiama era fuori orario attende anch'essa, finché non iniziano gli [orari di reperibilità](/docs/on-call/schedules#orari-di-reperibilità) della pianificazione, e poi chiama di nuovo dalla prima regola. |
| **Programmato**, **Iniziata** | L'esecuzione è in preparazione. Una che è ancora qui dopo 5 minuti non ha finito di avviarsi: passa a **In esecuzione** e avvisa da dove il suo avvio si è fermato. Una chiamata diretta o una chiamata di prova ancora qui viene fermata come **Errore**. |
| **In esecuzione** | L'esecuzione sta avvisando. OneUptime la fa avanzare ogni minuto. Un passo che fallisce per un momento, per esempio perché non è stato possibile raggiungere il database, viene ritentato un minuto dopo, poi dopo 2 e 4 minuti, poi ogni 5 minuti. |
| **Esecuzione completata** | Qualcuno ha riconosciuto, l'incidente o l'avviso è stato risolto, sono state usate tutte le regole e le ripetizioni, oppure la policy è stata archiviata. |
| **Esecuzione completata - nessuno è stato notificato** | L'esecuzione ha percorso ogni regola senza avvisare nessuno: di solito una pianificazione in cui nessuno è reperibile, o un livello senza destinatari. |
| **Errore** | L'esecuzione non è riuscita: un passo è fallito per 10 tentativi di fila, in circa 37 minuti, qualunque fosse il motivo. **Visualizza messaggio di stato** dice perché. Una regola di escalation eliminata non termina l'esecuzione: avvisa la regola successiva. |

Trovate i log di esecuzione in tre posti:

- nei **Log di esecuzione** della policy stessa, in **Log**;
- in **Reperibilità → Avanzato → Log di esecuzione**, per tutte le policy, dove le chiamate dirette da flussi di lavoro e chat compaiono come **Chiamata diretta**;
- nella pagina **Esecuzioni di reperibilità** di un incidente o di un avviso.

Ogni riga mostra che cosa ha avviato l'esecuzione, quando, il suo **Stato** e chi l'ha riconosciuta. **Visualizza cronologia** apre l'esecuzione. In alto trovi che cosa l'ha avviata e la policy eseguita, entrambe con un link; sotto c'è la sua **Cronologia di esecuzione**: ogni regola di escalation, chi ha avvisato, tramite quale pianificazione e come è finito ogni avviso. **Notificato tramite** mostra come ogni avviso ha raggiunto la persona: chiamata telefonica, SMS, e-mail, notifica push e così via. Una pianificazione in cui nessuno è reperibile mostra **Nessuno era di turno** al posto di una persona. Un livello che non ha avvisato nessuno dice perché, con **Proseguito senza attendere** sotto: la policy non lo ha atteso. Lo stesso vale per un livello di cui nessun avviso è stato consegnato, che mostra **Nessuna chiamata a questo livello è stata consegnata**. Una persona che un'altra policy, o un avviso mandato direttamente, stava già avvisando mostra **Già chiamato**: vedi [Quando avvisano più policy](#quando-avvisano-più-policy). Su OneUptime Cloud, i log di esecuzione richiedono il piano **Growth**.

## Archiviare o eliminare una policy

Archiviare toglie una policy dal servizio e conserva tutto: aprite le **Impostazioni** della policy e fate clic su **Archivia** nella sua scheda di archiviazione, oppure selezionate delle policy nell'elenco e scegliete **Archivia**.

- Una policy archiviata non avvisa nessuno. Gli incidenti e gli avvisi che la usano la saltano, e un'esecuzione ancora in escalation si ferma al passo successivo.
- Nessuno è reperibile per essa. Le persone che avvisava non ricevono messaggi sui loro turni per essa, **Reperibilità → Prontezza** tralascia chi non è avvisato da nessun'altra policy, e il loro [tempo di reperibilità](/docs/on-call/readiness#tempo-di-reperibilità-dellutente) per essa termina. Tutto riprende non appena se ne annulla l'archiviazione.
- Le regole, i modelli, i budget e i criteri dei monitor che la hanno la mantengono. Non può essere aggiunta ad altri finché non se ne annulla l'archiviazione.
- Esce dall'elenco **Policy di reperibilità** e passa in **Reperibilità → Avanzato → Policy archiviate**, dove **Annulla archiviazione** la rimette in servizio. Mantiene il suo nome: a chi crea una nuova policy con quel nome viene chiesto di annullare invece l'archiviazione di questa.

**Elimina policy**, in **Avanzato**, elimina la policy insieme alle sue regole di escalation e alle sue sostituzioni utente. L'eliminazione dall'elenco chiede prima conferma e propone di archiviare invece.

## Chi può modificare una policy

**Proprietario del progetto**, **Amministratore del progetto**, **Membro del progetto**, **Amministratore della reperibilità** e **Membro della reperibilità** possono creare, modificare ed eliminare le policy; **Visualizzatore** e **Visualizzatore della reperibilità** possono leggerle. In un ruolo personalizzato, i permessi sono **Create On-Call Policy**, **Edit On-Call Policy**, **Delete On-Call Policy** e **Read On-Call Policy**, e un ruolo limitato ad alcune etichette raggiunge solo le policy che le portano. Aggiungere proprietari e campi personalizzati richiede il piano **Growth** su OneUptime Cloud.

## API e Terraform

Le policy di reperibilità sono la risorsa `/api/on-call-duty-policy`, e la risorsa `oneuptime_on_call_policy` in Terraform:

| Impostazione | Campo dell'API |
| --- | --- |
| **Nome** | `name` |
| **Descrizione** | `description` |
| **Se nessuno riconosce dopo l'ultimo livello** | `repeatPolicyIfNoOneAcknowledges` |
| **Quante volte ancora?** | `repeatPolicyIfNoOneAcknowledgesNoOfTimes` |
| **Dopo quanti minuti?** | `acknowledgementTimeoutInMinutes` |
| **Ruolo** | `incidentRoleId` |
| Archiviata | `isArchived` |

`repeatPolicyIfNoOneAcknowledges` è `false` per **Interrompi gli avvisi** e `true` per **Ricomincia da Level 1**. Con `true`, `repeatPolicyIfNoOneAcknowledgesNoOfTimes` deve essere un numero intero pari ad almeno 1: OneUptime rifiuta `0`. Una policy più vecchia salvata con `0` non si ripete mai, e la dashboard la mostra come **Interrompi gli avvisi**.

`acknowledgementTimeoutInMinutes` è `null` per **Non avvisare di nuovo**, e un numero intero di minuti da 5 a 1440 per **Avvisa di nuovo**. OneUptime rifiuta qualsiasi altro valore.

`incidentRoleId` è l'ID di uno dei ruoli dell'incidente del progetto, oppure `null` per **Nessun ruolo**.

Per creare una policy con il suo primo livello in una sola richiesta, vedi [Creare regole con l'API o Terraform](/docs/on-call/escalation-rules#creare-regole-con-lapi-o-terraform).

## Risoluzione dei problemi

:::details Una policy è stata eseguita, ma nessuno è stato avvisato
La sua esecuzione indica **Esecuzione completata - nessuno è stato notificato**. Aprite **Visualizza cronologia**: una riga con **Nessuno era di turno** indica una pianificazione con un buco, e il messaggio di stato di una riga **Saltato** dice perché, per esempio qualcuno assente senza nessuno che lo sostituisca. **Reperibilità → Prontezza** mostra chi non è stato possibile raggiungere.
:::

:::details Il livello successivo è stato avvisato un minuto dopo la sua attesa
OneUptime fa avanzare le policy in corso una volta al minuto, quindi un livello viene avvisato al primo controllo dopo la fine della sua attesa.
:::

:::details Il livello successivo è stato avvisato subito, senza attendere
Il livello precedente non aveva nessuno da avvisare: nessun destinatario, nessuno reperibile nelle sue pianificazioni o nessuno raggiungibile. Un livello che non avvisa nessuno non ha attesa, quindi il livello successivo viene avvisato appena la policy lo raggiunge. **Visualizza cronologia** mostra perché quel livello non ha avvisato nessuno.

Oppure ogni avviso inviato dal livello precedente è stato segnalato come non consegnato, ad esempio un SMS che l'operatore telefonico non è riuscito a recapitare, e alle sue persone non restava niente da inviare: nessuno poteva vedere l'avviso per confermarlo. Il feed dell'incidente o dell'avviso lo indica, dopo una riga per ogni avviso fallito, e **Chi è stato avvisato** nell'incidente o nell'avviso dice perché ognuno è fallito. Vedi [Come i livelli avvisano le persone](/docs/on-call/escalation-rules#come-i-livelli-avvisano-le-persone).
:::

:::details Un incidente mostra una policy che non ha avvisato nessuno
La policy è archiviata: una policy archiviata resta sugli incidenti e sugli avvisi che la usano, non avvisa nessuno, e il suo log di esecuzione dice che non è stata eseguita. Ripristinatela in **Reperibilità → Avanzato → Policy archiviate**.
:::

:::details Qualcuno è stato avvisato due volte per lo stesso incidente
Chi è reperibile in due delle policy che l'incidente esegue viene avvisato una volta sola, dalla prima policy che lo raggiunge, e così chi viene raggiunto sia da una policy sia da un avviso da Slack, Microsoft Teams o da un flusso di lavoro. Anche la seconda lo avvisa quando si tratta di un nuovo avviso, di una policy avviata a mano, di un avviso mandato da Slack o Microsoft Teams o di un avviso agli osservatori, che avvisano da sé le proprie persone, oppure quando il suo primo avviso era già finito prima che la seconda lo raggiungesse: la persona l'aveva escalato, oppure si era fermato. **Visualizza cronologia** del secondo avviso mostra come **Già chiamato** chi non è stato avvisato di nuovo.
:::

:::details Una policy ha continuato ad avvisare dopo il riconoscimento dell'incidente
È stata avviata a mano, oppure è un nuovo avviso: continua finché non risponde qualcuno che ha avvisato, o finché l'incidente non viene risolto. Vedi [Quando avvisano più policy](#quando-avvisano-più-policy).
:::

## Passi successivi

:::cards
- [Regole di escalation](/docs/on-call/escalation-rules): Aggiungere i livelli che una policy avvisa, e quanto attende ciascuno.
- [Sostituzioni utente](/docs/on-call/user-overrides): Inviare gli avvisi di qualcuno a un collega mentre è assente.
- [Prontezza e report](/docs/on-call/readiness): Verificare che ogni persona che una policy avvisa sia raggiungibile.
:::
