# Prontezza e report

La prontezza risponde a una domanda prima che lo faccia un incidente: se qualcosa scattasse adesso, ogni persona che le vostre policy di reperibilità avvisano verrebbe davvero raggiunta? Elenca ogni destinatario del progetto, dice chi è pronto e chi no, e vi permette di ricordare alle persone di completare la loro configurazione. Il report **Tempo di reperibilità dell'utente** mostra poi per quanto tempo ogni persona è stata reperibile.

:::cards
- [Come viene stabilito uno stato](#come-viene-stabilito-uno-stato): Pronto, Da configurare o Irraggiungibile, e perché.
- [La pagina Prontezza](#la-pagina-prontezza): Ogni destinatario del progetto, in un solo elenco.
- [Ricordare alle persone di completare la configurazione](#ricordare-alle-persone-di-completare-la-configurazione): Un'e-mail che nomina ciò che manca.
- [Applicare la sequenza predefinita](#applicare-la-sequenza-predefinita): La sequenza predefinita del progetto, per le persone che scegliete.
- [Tempo di reperibilità dell'utente](#tempo-di-reperibilità-dellutente): Per quanto tempo ogni persona è stata reperibile.
:::

## Come viene stabilito uno stato

```mermaid title="Come viene stabilito lo stato di un destinatario"
flowchart TB
    who["Qualcuno che una<br/>policy può avvisare"] --> member{"Membro del<br/>progetto?"}
    member -->|"No"| unreachable["Irraggiungibile"]
    member -->|"Sì"| usable{"Un metodo verificato<br/>su un canale attivo?"}
    usable -->|"No"| unreachable
    usable -->|"Sì"| delivered{"I suoi ultimi avvisi<br/>sono stati consegnati?"}
    delivered -->|"Su nessun metodo"| unreachable
    delivered -->|"Non su uno dei metodi"| setup
    delivered -->|"Sì"| rules{"Una regola funzionante<br/>per ogni gravità?"}
    rules -->|"No"| setup["Da configurare"]
    rules -->|"Sì"| ready["Pronto"]
```

Un destinatario è chiunque una policy di reperibilità possa avvisare: una persona nominata in una regola di escalation, un membro di un team che una regola avvisa, qualcuno in un livello di una pianificazione che una regola avvisa, e il sostituto in una sostituzione utente non ancora finita. Una pianificazione che nessuna policy avvisa non aggiunge nessuno.

| Stato | Che cosa significa |
| --- | --- |
| **Pronto** | Ha un metodo verificato su un canale che il progetto ha attivato, e una regola funzionante per ogni gravità, su ogni scheda delle sue regole di reperibilità. |
| **Da configurare** | È raggiungibile, ma alcune gravità non hanno una regola funzionante, oppure gli ultimi avvisi inviati a uno dei suoi metodi non sono stati consegnati. La riga conta queste lacune, oppure indica **Mancata consegna**. |
| **Irraggiungibile** | Niente lo raggiunge: nessun metodo verificato, ogni metodo verificato è su un canale che il progetto ha disattivato o i suoi ultimi avvisi non sono stati consegnati, oppure non è membro del progetto. |

Una lacuna è una gravità senza regola, sulla scheda degli incidenti, degli episodi di incidenti, degli avvisi o degli episodi di avvisi. Una gravità è una lacuna anche finché nessuna delle sue regole può avvisare la persona: ognuna passa da un canale disattivato, o va a un dispositivo che non riceve più notifiche. **Copertura** sulla sua riga indica allora il canale e chi può attivarlo. Una regola così accanto a una che funziona non è una lacuna. Una regola che disattiva di proposito una gravità non è una lacuna. Un avviso che trova una lacuna raggiunge comunque la persona sui suoi metodi verificati, a meno che il progetto non abbia disattivato questo ripiego: vedi [Quando nessuna regola corrisponde](/docs/notifications/index#quando-nessuna-regola-corrisponde).

La prontezza guarda anche l'esito degli ultimi avvisi inviati a ogni numero SMS e WhatsApp. Quando i 3 più recenti degli ultimi 30 giorni sono tutti falliti per un motivo che dipende dal numero, come l'errore Twilio 30003 (il telefono è spento o non raggiungibile), 30005 (il numero è sconosciuto) o 21610 (la persona ha risposto STOP), quel numero non conta più come un modo per raggiungerla. **Copertura** nella sua riga lo segna come **Mancata consegna** e ne indica il motivo, con il codice di errore. Gli avvisi continuano a essere inviati a quel numero, e il primo che viene consegnato lo fa contare di nuovo. Un errore che non dipende dal numero, come uno del vostro account Twilio, non conta. Chiamate e notifiche push non vengono valutate in questo modo.

Gli indirizzi e-mail vengono valutati allo stesso modo, in base alle e-mail respinte. Quando le 3 più recenti inviate a un indirizzo negli ultimi 30 giorni sono state tutte respinte per un motivo che dipende dall'indirizzo, come l'errore SMTP 550 5.1.1 (la casella non esiste) o 550 5.2.1 (la casella è disattivata), quell'indirizzo non conta più come un modo per raggiungere la persona, e **Copertura** lo segna come **Mancata consegna**, con il codice di errore. Gli avvisi continuano a essere inviati a quell'indirizzo, e il primo che non viene respinto lo fa contare di nuovo. Un rifiuto per qualsiasi altro motivo, come un'e-mail rifiutata come spam, non conta. Solo il servizio di posta del server stesso segnala le e-mail respinte, una volta configurato per farlo: vedi [Leggere le email respinte e le segnalazioni di spam](/docs/emails/email-providers#leggere-le-email-respinte-e-le-segnalazioni-di-spam). Di un'e-mail inviata tramite il server SMTP di un progetto non arriva mai alcuna segnalazione, quindi conta come consegnata.

Quando il progetto chiede a tutte le persone reperibili un metodo telefonico, in **Telefono per le persone reperibili**, un destinatario senza un numero verificato per SMS, chiamate telefoniche o WhatsApp viene anche segnato **Nessun metodo telefonico**, qualunque sia il suo stato, e Stato della configurazione lo nomina. Nessuno resta escluso: una chiamata lo raggiunge comunque sui metodi che ha.

Dove un server self-hosted raggiunge già, prima che sia verificato, un numero per SMS o chiamate telefoniche aggiunto da un amministratore, Prontezza conta quel numero come un metodo verificato, e così fa **Applica sequenza predefinita**: vedi [Verificare i numeri di telefono dei membri del team](/docs/self-hosted/twilio-integration#5-verificare-i-numeri-di-telefono-dei-membri-del-team).

## La pagina Prontezza

Aprite **Reperibilità → Prontezza**. La scheda **Preparazione della reperibilità** elenca ogni persona che una policy di reperibilità del progetto può raggiungere, prima quelle che hanno bisogno di qualcosa. Chiunque nel progetto può aprirla.

Sopra l'elenco, i riquadri contano **Destinatari**, **Pronto**, **Da configurare** e **Irraggiungibile**. Fate clic su **Pronto**, **Da configurare** o **Irraggiungibile** per elencare solo quei destinatari, e fate di nuovo clic per elencare tutti.

| Colonna | Che cosa mostra |
| --- | --- |
| **Destinatario** | La persona, con il suo indirizzo e-mail. |
| **Stato** | **Pronto**, **Irraggiungibile**, quante lacune ha, oppure **Mancata consegna**. |
| **Canali** | Un segmento per canale: pieno per un metodo verificato, vuoto per uno non ancora verificato. |
| **Copertura** | Quante gravità hanno una regola, su ogni scheda, sul totale. |
| **Raggiunto tramite** | Come la raggiungono le policy: ogni team che la avvisa tramite una regola di escalation, con il suo nome, oppure **Diretto**, **Pianificazione** o **Sostituzione**. |

**Copertura** su una riga mostra i metodi di notifica della persona, perché ha il suo stato e una griglia di ogni gravità con o senza regola. L'imbuto filtra l'elenco per **Destinatario**, **Stato**, **Team** o **Raggiunto tramite**. La risposta può avere un minuto: **Aggiorna** la ricalcola.

## Ricordare alle persone di completare la configurazione

Solo la persona stessa può aggiungere e verificare i propri metodi di notifica e le proprie regole, quindi la soluzione è chiederglielo.

:::steps
1. Nella pagina Prontezza, spuntate i destinatari a cui inviare un promemoria. Un destinatario pronto riceve un promemoria solo quando è segnato **Nessun metodo telefonico**: non c'è nient'altro da ricordargli.
2. Fate clic su **Invia promemoria di configurazione**. La conferma nomina ogni persona a cui sta per scrivere.
3. Confermate. Ogni persona riceve un'e-mail che nomina ciò che manca nella sua configurazione, con un link alla pagina che lo sistema.
:::

Un banner indica poi quanti promemoria sono stati inviati, saltati o non riusciti, e perché per ciascuno di quelli non inviati. Nessuno riceve più di un promemoria ogni 24 ore, e un invio raggiunge al massimo 250 persone. Inviare promemoria richiede **Proprietario del progetto**, **Amministratore del progetto** o **Amministratore della reperibilità**, oppure **Edit On-Call Policy** in un ruolo personalizzato.

## Applicare la sequenza predefinita

Quando il progetto ha una sequenza predefinita (vedi [La sequenza predefinita](/docs/notifications/on-call-rules#la-sequenza-predefinita)), potete darla alle persone che hanno già regole proprie.

:::steps
1. Nella pagina Prontezza, spuntate i destinatari.
2. Fate clic su **Applica sequenza predefinita**. La conferma mostra la sequenza e nomina tutte le persone che cambia.
3. Confermate. Le regole di ogni persona per ogni gravità vengono sostituite dalla sequenza, sui metodi che ha verificato.
:::

Un modo che qualcuno non ha verificato viene escluso, e al suo posto quella persona tiene i propri passaggi; chi non ha verificato nessuno dei modi della sequenza resta com'era. Un banner indica poi, per ogni persona, cosa è stato applicato o perché no, per canale: i numeri e gli indirizzi di nessuno vengono mostrati. Ogni persona le cui regole sono cambiate riceve un'e-mail, e ogni modifica compare nel log di audit del progetto. Applicarla richiede **Proprietario del progetto** o **Amministratore del progetto**, oppure **Edit User Notification Rules** in un ruolo personalizzato.

## La prontezza in altre pagine

- Nella **Panoramica** di una policy, **Prontezza dei destinatari** elenca ogni persona che quella policy può avvisare e che richiede attenzione, e **Ricontrolla** la rilegge. La vostra riga ha un pulsante verso la pagina che sistema il problema; quella di un'altra persona apre un'e-mail per lei nel vostro programma di posta, con la soluzione dentro.
- Nelle **Regole di escalation** di una policy, un livello i cui destinatari non possono essere avvisati tutti lo indica sulla sua scheda. Vedi [Il riepilogo dell'escalation](/docs/on-call/escalation-rules#il-riepilogo-dellescalation).
- In **Utenti**, aprite un membro e poi **Prontezza** nella sezione **Reperibilità**: il suo stato, i suoi metodi e la sua griglia di copertura.
- Per la vostra configurazione, **Impostazioni utente → Elenco di configurazione** vi guida. Vedi [L'elenco di configurazione](/docs/notifications/index#lelenco-di-configurazione).
- Chi è in una politica e non ha finito la propria configurazione vede **Completa la configurazione delle tue notifiche** nella campanella in alto in ogni pagina, che apre il suo elenco di configurazione.

## L'e-mail settimanale sulla prontezza

Una volta a settimana, OneUptime controlla ogni progetto che ha una policy di reperibilità. Quando qualcuno è **Irraggiungibile** o **Da configurare**, i Proprietari del progetto ricevono un'e-mail che elenca queste persone in gruppi, chi non può essere avvisato affatto, chi è raggiungibile con lacune e chi è raggiungibile ma i cui ultimi avvisi a uno dei metodi non sono stati consegnati, fino a 20 nomi ciascuno, con un link alla pagina Prontezza.

Una settimana in cui tutti sono pronti non invia niente, quindi l'e-mail significa sempre che c'è qualcosa da sistemare. Quando qualcuno non può essere avvisato affatto, il suo oggetto inizia con `[Action Required]`.

## Tempo di reperibilità dell'utente

**Reperibilità → Report → Tempo di reperibilità dell'utente** mostra per quanto tempo ogni persona è stata reperibile, in un periodo che scegliete: all'inizio **Ultimo mese**.

| Colonna | Che cosa mostra |
| --- | --- |
| **Utente** | La persona. |
| **Tempo in cui l'utente era reperibile** | Il suo tempo di reperibilità nel periodo, in ore e minuti. |

Il tempo viene registrato man mano che le persone entrano ed escono dalla reperibilità: da quando una pianificazione che una regola avvisa passa loro un turno, o vengono aggiunte a una regola direttamente o tramite un team, fino al passaggio di consegne o fino a quando vengono rimosse. La reperibilità tramite due policy contemporaneamente conta una sola volta, e il tempo ancora in corso conta fino ad adesso.

La **Cronologia delle reperibilità** e i feed del calendario mostrano i turni passati secondo la rotazione come è configurata oggi. Questo report invece viene scritto mentre accade, quindi usatelo per le verifiche di equità e per il compenso della reperibilità.

> [!NOTE]
> Su OneUptime Cloud, il report richiede il piano **Growth**, e il tempo terminato da più di 200 giorni viene eliminato. Un'installazione self-hosted lo conserva tutto.

## Risoluzione dei problemi

:::details Qualcuno è irraggiungibile, ma ha un numero di telefono verificato
I suoi metodi potrebbero essere tutti su canali che il progetto ha disattivato: SMS, chiamate, WhatsApp e Telegram partono disattivati in un nuovo progetto. Vedi [Attivare un canale per il progetto](/docs/notifications/notification-methods#attivare-un-canale-per-il-progetto).

Oppure gli ultimi avvisi inviati al numero non sono stati consegnati: **Copertura** nella sua riga allora lo indica, con il codice di errore. Il numero potrebbe essere passato a qualcun altro, il telefono potrebbe essere spento, oppure la persona potrebbe aver risposto STOP. Chiedetele di controllarlo in **Impostazioni utente → Metodi di notifica**, o di aggiungere un altro metodo. Il primo avviso consegnato a quel numero lo fa contare di nuovo.
:::

:::details Qualcuno manca dall'elenco
L'elenco contiene solo persone che una policy di reperibilità può avvisare. Ne restano fuori un membro di un team che non ha accettato l'invito, qualcuno in una pianificazione che nessuna policy avvisa e un sostituto la cui sostituzione è finita.
:::

:::details I proprietari non ricevono mai l'e-mail settimanale
Viene inviata solo in una settimana in cui qualcuno è **Irraggiungibile** o **Da configurare**, e solo ai Proprietari del progetto.
:::

## Passi successivi

:::cards
- [Come OneUptime vi raggiunge](/docs/notifications/index): I metodi, le regole e il ripiego dietro ogni stato.
- [Metodi di notifica](/docs/notifications/notification-methods): Aggiungere e verificare i modi in cui OneUptime raggiunge qualcuno.
- [Come contattarmi](/docs/notifications/on-call-rules): Colmare le lacune, gravità per gravità.
:::
