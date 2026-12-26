# Regole e impostazioni della manutenzione

La configurazione della manutenzione si trova dentro **Manutenzione programmata**, non nelle **Impostazioni del progetto**: le regole che agiscono su ogni nuovo evento e le impostazioni che danno forma a ogni evento del progetto. Questa pagina è il riferimento per ciascuna di esse, e per chi può modificarle.

:::cards
- [Le regole che un nuovo evento attraversa](#le-regole-che-un-nuovo-evento-attraversa): In ordine, e cosa fa ciascuna.
- [Regole di promemoria](#regole-di-promemoria): Ricordare l'evento ai proprietari finché non è completato.
- [Impostazioni](#impostazioni): Modelli di note, campi personalizzati, misurazioni e numerazione.
- [Chi può modificarle](#chi-può-modificarle): I ruoli della manutenzione, e i piani.
:::

## Dove si trovano le impostazioni della manutenzione

Aprite **Manutenzione programmata** dal menu **Prodotti** nella barra superiore. Le sezioni **Regole** e **Impostazioni** del suo menu laterale partono chiuse, quindi apritele prima. Ogni pagina qui vale per tutto il progetto, a un indirizzo che inizia con `/dashboard/{projectId}/scheduled-maintenance-events/settings/`.

| Pagina delle regole | Cosa fa                                                            |
| ------------------ | ------------------------------------------------------------------- |
| **Regole del proprietario** | Aggiunge proprietari agli eventi che corrispondono.        |
| **Regole di runbook** | Avvia runbook per gli eventi che corrispondono.                  |
| **Regole etichette** | Aggiunge etichette agli eventi che corrispondono.                 |
| **Regole dei promemoria** | Ricorda l'evento ai proprietari a intervalli finché non è completato. |
| **Log di audit** | Elenca chi ha creato, modificato o eliminato una di queste regole, e quando. |

La sezione **Impostazioni** contiene **Stato della manutenzione**, trattato in [Stati della manutenzione](/docs/scheduled-maintenance/states), **Modelli di manutenzione**, trattato in [Modelli ed eventi ricorrenti](/docs/scheduled-maintenance/templates), poi **Modelli di note**, **Approvazione delle note pubbliche**, **Campi personalizzati**, **Misurazioni**, **Impostazioni del calendario** e **Numerazione**. **Impostazioni del calendario** è trattato in [Calendario della manutenzione](/docs/scheduled-maintenance/calendar#calendari-esterni), il resto più sotto.

La sezione **Area di lavoro** contiene le regole Slack e Microsoft Teams che pubblicano gli eventi nei canali: ogni evento quando viene creato, poi i suoi cambiamenti di stato, le note, i proprietari aggiunti e rimossi e i promemoria, secondo ciò che ogni regola sceglie nel suo passaggio **Aggiornamenti**. Vedere [Slack](/docs/workspace-connections/slack#regole-di-notifica) e [Microsoft Teams](/docs/workspace-connections/microsoft-teams#regole-di-notifica).

## Le regole che un nuovo evento attraversa

```mermaid title="Le regole che un nuovo evento attraversa, in ordine"
flowchart TB
    created["Un nuovo evento"] --> owners["Regole del proprietario<br/>aggiungono proprietari"]
    owners --> labels["Regole etichette<br/>aggiungono etichette"]
    labels --> runbooks["Regole di runbook<br/>avviano runbook"]
    runbooks --> reminders["Regole di promemoria<br/>pianificano promemoria"]
```

Le regole differiscono nel modo in cui si risolvono più corrispondenze:

- **Regole del proprietario**, **Regole etichette** e **Regole di runbook** agiscono tutte quando corrispondono. Proprietari ed etichette aggiunti da più regole vengono aggiunti una volta sola.
- **Regole dei promemoria** vengono controllate dall'alto verso il basso nel loro elenco, e vince la prima che corrisponde. Trascinate una regola per cambiarne la posizione; una nuova regola va in fondo.

Una nuova regola parte abilitata; disattivate **Abilitato** nel suo modulo di modifica per metterla in pausa, e l'elenco mostra per ogni regola un **Abilitato** verde o un **Disabilitato** grigio. Le regole del proprietario, delle etichette e di runbook agiscono sugli eventi creati dopo averle salvate. Per applicare una regola del proprietario o delle etichette agli eventi che avete già, usate **Esegui ora**: vedere [Eseguire le regole sulle risorse esistenti](/docs/configuration/run-rules-now).

## Regole del proprietario e delle etichette

Le **Regole del proprietario** aggiungono utenti e team proprietari ai nuovi eventi che corrispondono, e le **Regole etichette** aggiungono etichette. Crearne una richiede due passi: **Corrispondenza**, le condizioni, poi **Proprietari** o **Etichette**, ciò che la regola aggiunge.

Nel passaggio **Corrispondenza**, **Si applica a** parte da **Tutti gli eventi di manutenzione**: la regola agisce su ogni nuovo evento. Per restringerla, scegliete **Solo gli eventi di manutenzione che soddisfano le condizioni**, compilate la condizione che si apre, poi fate clic su **Aggiungi condizione** per ciascuna delle altre. Con due o più condizioni, scegliete **Soddisfa tutte**, dove ogni condizione deve valere, oppure **Soddisfa almeno una**, dove ne basta una.

| Condizione                                                      | Confronta con                                                              |
| --------------------------------------------------------------- | -------------------------------------------------------------------------- |
| **Monitor**, **Etichette evento**, **Etichette del monitor**    | **Ha uno qualsiasi di**, **Ha tutti i** o **Non ha nessuno di**, rispetto ai monitor o alle etichette che scegliete. |
| **Titolo evento**, **Descrizione dell'evento**, **Nome del monitor**, **Descrizione del monitor** | **Contiene**, **Non contiene**, **Uguale a**, **Diverso da**, **Inizia con**, **Termina con**, senza distinguere maiuscole e minuscole, oppure **Corrisponde al pattern** e **Non corrisponde al pattern**, per un'espressione regolare o un carattere jolly `*`. |

- **Una regola può ereditare.** Chiusi in **Eredita proprietari** o **Eredita etichette**, sei interruttori trasmettono i proprietari o le etichette dei monitor, degli host, dei cluster Kubernetes, degli host Docker, degli host Podman e dei servizi dell'evento.
- **Una nuova regola deve aggiungere qualcosa**: scegliete almeno un proprietario o un'etichetta, oppure attivate un interruttore.
- **Notifica ai proprietari**, in **Altri campi** di una regola del proprietario, decide se le persone aggiunte vengono avvisate.

[Regole per etichette e proprietari](/docs/configuration/label-and-owner-rules) descrive il modulo passo per passo, per ogni tipo di risorsa.

## Regole di runbook

Le **Regole di runbook** avviano un runbook quando un nuovo evento corrisponde, come una checklist prima di ogni aggiornamento del database. Corrispondono alle stesse cose delle regole del proprietario e delle etichette; gli eventi non hanno gravità, quindi le regole di runbook della manutenzione non la offrono. L'esecuzione viene collegata all'evento, nella sua pagina **Runbook**. Vedere [Regole di runbook](/docs/runbooks/rules).

## Regole di promemoria

**Manutenzione programmata → Regole → Regole dei promemoria** ricorda l'evento ai suoi proprietari finché il lavoro non viene approvato. Ogni evento riceve la prima regola che gli corrisponde, dall'alto verso il basso nell'elenco.

:::steps
### Scegliere su quali eventi ricordare

Fate clic su **Crea: Scheduled Maintenance Reminder Rule**. In **Corrispondenza**, lasciate selezionato **Tutti gli eventi di manutenzione** per ricordare ogni evento, oppure scegliete **Solo gli eventi di manutenzione che soddisfano le condizioni** e poi le **Etichette** a cui si applica.

### Impostare l'intervallo

In **Promemoria**, impostate **Intervallo del promemoria (minuti)**, ogni quanto vengono ricordati i proprietari, e scegliete quando inviare i promemoria in **Promemoria ai proprietari**. Il suo **Nome** segue entrambi, per esempio «Promemoria ogni 30 minuti mentre è in corso», finché non ne digitate uno vostro, e una **Descrizione** attende sotto **Altri campi**. Poi create la regola.
:::

| Risposta | Quando i proprietari ricevono i promemoria |
| --- | --- |
| **Mentre è in corso** | Dall'inizio dell'evento fino alla sua fine. Una nuova regola parte da questa risposta. |
| **Prima che inizi** | Da quando l'evento viene programmato fino al suo inizio. |
| **Prima che inizi e mentre è in corso** | Da quando l'evento viene programmato fino alla sua fine. |

L'API e Terraform rifiutano una regola che attenderebbe l'inizio dell'evento e si fermerebbe quando inizia: non invierebbe mai un promemoria. Una regola più vecchia salvata così è contrassegnata nell'elenco con **Non invia mai promemoria**, e il suo modulo vi chiede di scegliere quando ricordare.

I proprietari ricevono ogni promemoria come **Promemoria manutenzione**, attivo via e-mail per ogni nuovo membro. Salvare, modificare o eliminare una regola di promemoria riassegna la regola a ogni evento non ancora completato. Se ne cambiate solo il nome o la descrizione, i prossimi promemoria restano come sono. Per fermare i promemoria di un evento, disattivate **Invia promemoria** nella sua pagina **Impostazioni**; salva nel momento in cui lo spostate.

Questi promemoria sono per il vostro team. I promemoria che gli iscritti delle vostre pagine di stato ricevono prima dell'inizio di un evento si impostano sull'evento stesso, in **Promemoria prima dell'evento**. Un promemoria che non può partire quando è previsto viene ritentato ogni minuto finché l'evento non inizia o non è il momento del suo promemoria successivo, e nessuno lo riceve due volte. Il feed dell'evento dice quando uno è stato abbandonato.

## Impostazioni

### Modelli di note

**Manutenzione programmata → Impostazioni → Modelli di note** contiene testi pronti per gli aggiornamenti sulla manutenzione. La scheda **Modelli di note pubbliche o private per gli eventi di manutenzione** li elenca; **Crea: Modello di nota per la manutenzione programmata** chiede un **Nome del modello**, una **Descrizione del modello** e la **Nota**. Un modello viene offerto quando qualcuno scrive una nota pubblica o privata su un evento e quando ne cambia lo stato, e il suo testo si può modificare prima della pubblicazione. A differenza dei modelli di nota degli incidenti, i modelli di nota della manutenzione non compilano variabili.

### Approvazione delle note pubbliche

**Manutenzione programmata → Impostazioni → Approvazione delle note pubbliche** fa approvare le note pubbliche degli eventi di manutenzione prima che vengano pubblicate. Funziona come la pagina degli incidenti, con un proprio interruttore e propri passaggi: attivate **Richiedi l'approvazione prima che le note pubbliche vengano pubblicate** e scegliete chi approva in **Chi approva**. Così le note di manutenzione possono richiedere un'approvazione mentre quelle degli incidenti no, o essere approvate da altre persone. Solo **Proprietario del progetto** e **Amministratore del progetto** possono modificarla. Vedete [Approvazione delle note pubbliche](/docs/incidents/settings#approvazione-delle-note-pubbliche) per i passaggi e [Approvazione delle note pubbliche](/docs/incidents/notes-owners-and-feed#approvazione-delle-note-pubbliche) per che cosa fa una nota mentre attende.

### Campi personalizzati

**Manutenzione programmata → Impostazioni → Campi personalizzati** aggiunge campi vostri a ogni evento, come un ticket di modifica o un livello del cliente. Compilateli nella pagina **Campi personalizzati** di un evento, oppure tramite l'API come `customFields`. Un campo può copiare il suo valore da un campo personalizzato di un monitor invece di essere digitato: vedere [Campi copiati da un monitor](/docs/incidents/settings#campi-copiati-da-un-monitor), che funziona allo stesso modo per gli eventi.

### Misurazioni

**Manutenzione programmata → Impostazioni → Misurazioni** misura quanto durano le cose in ogni evento. Scegliete **Ritardo di inizio**, dall'inizio pianificato a quando inizia, **Sforamento**, dalla fine pianificata a quando termina, oppure **Durata della manutenzione**, da quando inizia a quando termina; oppure due momenti vostri con **Qualcos'altro**. Ogni misurazione viene mostrata sulla pagina dell'evento e rappresentata come `oneuptime.scheduled-maintenance.measurement.<key>`. Vedere [Misurazioni](/docs/incidents/settings#misurazioni), che funziona allo stesso modo per gli eventi.

### Numerazione

**Manutenzione programmata → Impostazioni → Numerazione** imposta il testo davanti ai numeri degli eventi: `SM-` in un nuovo progetto, oppure `#` senza prefisso. **Aggiorna** chiede il **Prefisso del numero della manutenzione programmata** e mostra un'anteprima del numero mentre scrivete. Solo gli eventi creati dopo ricevono il nuovo prefisso; quelli esistenti mantengono i loro numeri. Le regole per un prefisso sono in [Prefissi del numero](/docs/incidents/settings#prefissi-dei-numeri).

La scheda **Numero successivo** sotto imposta il numero che riceve il prossimo evento, per proseguire i numeri di un altro strumento: **Aggiorna** apre **Numero successivo della manutenzione programmata**, che deve essere maggiore del più alto usato finora. Vedete [Numeri successivi](/docs/incidents/settings#numeri-successivi).

> [!NOTE]
> Su OneUptime Cloud, i campi personalizzati richiedono il piano **Growth** o superiore, così come aggiungere e modificare stati di manutenzione e modelli.

## Flussi di lavoro

Ogni modello della manutenzione ha trigger e azioni dei flussi di lavoro, con il suo nome: **Alla creazione: Evento di manutenzione**, **All'aggiornamento: Evento di manutenzione**, **Alla creazione o all'aggiornamento: Evento di manutenzione** e **All'eliminazione: Evento di manutenzione**, lo stesso per **Scheduled Maintenance State Timeline** e gli altri, e azioni come **Crea: Evento di manutenzione (un record)** e **Aggiorna: Evento di manutenzione (un record)**. Le definizioni dei campi personalizzati e i valori delle misurazioni sono le eccezioni: non hanno passi dei flussi di lavoro. Vedere [Panoramica dei flussi di lavoro](/docs/workflows/index).

## Chi può modificarle

| Ruolo                             | Cosa può fare                                                                                        |
| --------------------------------- | ---------------------------------------------------------------------------------------------------- |
| **Visualizzatore della manutenzione programmata**  | Legge gli eventi, e non modifica nulla.                                                              |
| **Membro della manutenzione programmata**  | Crea, modifica ed elimina eventi con le loro note, cronologie di stato e proprietari, e entrambi i tipi di modelli. |
| **Amministratore della manutenzione programmata**   | Tutto ciò che fa un membro, e in più crea, modifica ed elimina gli stati di manutenzione.            |

Regole, campi personalizzati e misurazioni richiedono **Proprietario del progetto** o **Amministratore del progetto**, oppure un ruolo personalizzato con il permesso proprio di quella pagina, come **Create Scheduled Maintenance Owner Rule**. Le regole di runbook accettano anche **Amministratore dei runbook**. **Membro del progetto** lavora con eventi e modelli, come **Membro della manutenzione programmata**. Vedere [Utenti, team e autorizzazioni](/docs/permissions/index).

## Risoluzione dei problemi

:::details Una regola del proprietario non ha aggiunto nessuno a un nuovo evento
Aprite la regola e controllate le sue condizioni: con **Soddisfa tutte**, ognuna deve valere. Il testo viene confrontato così come è scritto, a parte maiuscole e minuscole, quindi **Contiene** `db upgrade` non corrisponde a «DB-Upgrade»; scegliete **Corrisponde al pattern** e scrivete `db.upgrade`. Inoltre una regola agisce solo sugli eventi creati dopo il suo salvataggio: usate **Esegui ora** per quelli che avete già.
:::

:::details I proprietari non hanno ricevuto nessun promemoria
Controllate che una regola di promemoria corrisponda alle etichette dell'evento, che **Invia promemoria** dell'evento sia attivo e che **Promemoria manutenzione** sia attivo nelle impostazioni delle notifiche dei proprietari. Una regola impostata su **Mentre è in corso** non invia nulla prima che l'evento inizi.
:::

## Passi successivi

:::cards
- [Stati della manutenzione](/docs/scheduled-maintenance/states): La pagina Stato della manutenzione, e cosa fa ogni stato.
- [Modelli ed eventi ricorrenti](/docs/scheduled-maintenance/templates): La pagina Modelli di manutenzione, nel dettaglio.
- [Regole per etichette e proprietari](/docs/configuration/label-and-owner-rules): Il modulo delle regole, passo per passo.
- [Impostazioni notifiche](/docs/notifications/notification-settings): Come ogni proprietario sceglie cosa gli arriva.
:::
