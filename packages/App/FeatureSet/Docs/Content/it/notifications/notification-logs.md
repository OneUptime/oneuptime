# Log di notifica

I log di notifica elencano ogni messaggio che OneUptime ha inviato per il tuo progetto, una scheda per canale, e che fine ha fatto ciascuno: se è partito, se è arrivato e, se no, perché. Aprili in **Impostazioni del progetto → Notifiche → Log di notifica**, oppure in **Log di notifica** di un incidente, un avviso, un evento di manutenzione, una pagina di stato o una policy di reperibilità, per ciò che è stato inviato al riguardo. Nel messaggio di una chiamata, `[link]` sta al posto dei link che la riconoscono e la escalano, che sono solo per la persona a cui è stata inviata.

:::cards
- [Leggere uno stato](#leggere-uno-stato): Il suo colore dice dove si trova il messaggio, e puntarlo dice cosa significa.
- [SMS](#sms): Invio in corso, poi Inviati, poi Consegnati, come lo segnala l'operatore.
- [Chiamate](#chiamate): In chiamata, poi come è terminata la chiamata.
- [WhatsApp e Telegram](#whatsapp-e-telegram): Cosa segnala ogni app dopo aver preso un messaggio.
- [Email, push, webhook e aree di lavoro](#email-push-webhook-e-aree-di-lavoro): Successo, oppure Errore e perché, e se un'email è stata respinta.
- [Quando un SMS resta Inviati](#quando-un-sms-resta-inviati): Gli operatori che non rispondono mai, e le segnalazioni che non arrivano mai.
:::

## Leggere uno stato

Ogni stato è una pillola il cui colore dice dove si trova il messaggio:

| Colore | Dove si trova il messaggio |
| --- | --- |
| Grigio | Consegnato al fornitore, o trattenuto per un riepilogo, e non è ancora tornato nulla, come **Invio in corso**. |
| Blu | Il fornitore lo ha, e deve ancora dire come è finito, come **Inviati** per un SMS o **In chiamata** per una chiamata. |
| Verde | Ha raggiunto la persona, come **Consegnati**, oppure questo è l'ultimo stato che avrà. |
| Giallo | Ha raggiunto il telefono e nessuno ha risposto, come **Chiamata persa**, è partito con un avviso, oppure è stato trattenuto e poi non è più servito. |
| Rosso | Non ha raggiunto la persona, come **Non consegnato**, **Non riuscito**, **Errore** o **Saldo insufficiente**. |

Punta uno stato, toccalo o raggiungilo con il tasto Tab, e ti dirà cosa significa e cosa viene dopo. **Visualizza messaggio di stato**, nel menu della riga, mostra cosa ha risposto il fornitore, come l'ID del messaggio o il motivo del fallimento. Il filtro **Stato** di ogni scheda elenca tutti gli stati che la scheda può mostrare, nell'ordine in cui un messaggio li attraversa. Le schede SMS, chiamate, WhatsApp, Telegram e webhook possono mostrare anche una colonna **Tentativi**: quanti tentativi sono serviti per consegnare il messaggio. Un tentativo che non ha mai raggiunto il fornitore, perché il suo nome non si è risolto o ha rifiutato la connessione, viene ripetuto un secondo o due dopo. Un tentativo che potrebbe averlo raggiunto non viene mai ripetuto, così nessun messaggio viene inviato due volte.

La scheda **Chi è stato avvisato**, nella panoramica di un incidente o di un avviso, il risultato di una chiamata di test e i tuoi **Log di reperibilità** mostrano lo stato di ogni messaggio allo stesso modo e con gli stessi colori: una chiamata che sta ancora squillando risulta **In chiamata** anche lì, mai **Inviati**, un SMS che il suo operatore ha consegnato risulta **Consegnati**, e un messaggio WhatsApp che è stato aperto risulta **Letto**. Sotto un messaggio che non è riuscito o a cui nessuno ha risposto, la scheda «Chi è stato avvisato» e il risultato di una chiamata di test dicono perché nella tua lingua: cosa significa il suo codice di errore e cosa fare, con il codice collegato alla pagina di Twilio, oppure come è terminata la chiamata.

## SMS

```mermaid title="Gli stati di un SMS, da OneUptime al telefono"
flowchart TB
    sending["Invio in corso:<br/>in viaggio<br/>verso l'operatore"] --> sent["Inviati:<br/>ce l'ha l'operatore"]
    sent --> delivered["Consegnati:<br/>ha raggiunto<br/>il telefono"]
    sent --> undelivered["Non consegnato:<br/>l'operatore non<br/>ha potuto consegnarlo"]
    sending --> failed["Non riuscito:<br/>non è stato<br/>possibile inviarlo"]
```

| Stato | Cosa significa |
| --- | --- |
| **Invio in corso** | OneUptime ha passato l'SMS a Twilio, che lo sta inoltrando all'operatore. |
| **Inviati** | L'operatore ha accettato l'SMS. Passa a **Consegnati** o **Non consegnato** non appena l'operatore risponde. |
| **Consegnati** | L'operatore ha confermato che l'SMS ha raggiunto il telefono. È l'ultimo stato di un SMS arrivato. |
| **Non consegnato** | L'operatore non è riuscito a consegnarlo. **Codice di errore** indica il motivo e cosa significa il codice. |
| **Non riuscito** | Twilio non è riuscito a inviarlo. **Codice di errore** indica il motivo. |
| **Errore** | Non è stato inviato, per esempio perché gli SMS sono disattivati per il progetto, o perché Twilio ha rifiutato il numero. **Visualizza messaggio di stato** indica il motivo. |
| **Saldo insufficiente** | Non è stato inviato: il saldo del progetto non bastava a pagarlo. |
| **Successo** | È stato inviato prima che OneUptime tracciasse la consegna, e Twilio lo ha accettato. |
| **Trattenuto** | La persona aveva raggiunto il [limite](/docs/on-call/policies#limitare-sms-e-chiamate-in-una-tempesta-di-avvisi) del progetto, quindi non c'è stato un invio a parte. Al posto di tutti quelli trattenuti parte un unico riepilogo: **Visualizza messaggio di stato** indica quando. |
| **Inviato in un riepilogo** | È stato trattenuto, e un unico riepilogo ha informato la persona di tutti quelli trattenuti. **Visualizza messaggio di stato** indica quando. |
| **Saltato** | È stato trattenuto, e nessun riepilogo ha dovuto parlarne: non serviva più a nessuno, oppure è partita la chiamata di reperibilità stessa. |

Un SMS che il gateway per SMS e chiamate del server ha preso resta **Inviati**, in verde: il gateway non segnala la consegna, quindi questo è il suo ultimo stato.

Twilio segnala a OneUptime ogni cambiamento non appena avviene, firmato con il token di autenticazione dell'account da cui è partito l'SMS, e OneUptime rifiuta ogni segnalazione che non sia di Twilio. Per questo Twilio deve poter raggiungere il tuo server: vedi [Integrazione Twilio](/docs/self-hosted/twilio-integration).

### Codici di errore

Ogni codice in **Codice di errore** apre la pagina di Twilio dedicata a quel codice, che elenca cosa può causarlo. Sotto i codici con cui un SMS fallisce più spesso, il log dice in una riga cosa significano, e la scheda «Chi è stato avvisato» e il risultato di una chiamata di test dicono anche cosa fare:

| Codice | Cosa significa | Cosa fare |
| --- | --- | --- |
| `20003` | Twilio non ha accettato le credenziali dell'account. | Controlla il SID dell'account e il token di autenticazione dell'account Twilio usato per l'invio. |
| `21211` | Il numero non è un numero di telefono valido. | Controlla il numero, con il prefisso internazionale, nei metodi di notifica del destinatario. |
| `21408` | L'account Twilio non è autorizzato a inviare SMS verso questo paese. | Consenti gli SMS verso questo paese nelle autorizzazioni geografiche dell'account Twilio. |
| `21606` | Il numero mittente non può inviare SMS per questo account Twilio. | Invia da un numero dell'account Twilio che possa inviare SMS. |
| `21608` | Un account Twilio di prova può inviare solo ai numeri verificati al suo interno. | Verifica il numero nell'account Twilio oppure aggiorna l'account. |
| `21610` | Il destinatario ha risposto STOP, quindi Twilio non gli invia più SMS da questo numero. | Il destinatario può rispondere START al numero mittente per ricevere di nuovo SMS da quel numero. |
| `21612` | Il numero mittente non può raggiungere questo numero. | Invia da un numero che possa raggiungere questo, per esempio uno dello stesso paese. |
| `21614` | Il numero non è un numero di cellulare, ma per esempio un telefono fisso. | Usa un numero di cellulare per gli SMS oppure raggiungi il destinatario con una telefonata. |
| `30001` | Sono stati inviati troppi SMS insieme e la coda di Twilio si è saturata. | Riprova tra poco oppure invia meno SMS alla volta. |
| `30002` | L'account Twilio è stato sospeso prima che l'SMS partisse. | Chiedi a Twilio di ripristinare l'account. |
| `30003` | Il telefono è spento o irraggiungibile. | Raggiungi il destinatario in un altro modo oppure riprova quando il telefono sarà di nuovo acceso. |
| `30004` | Il numero è bloccato per la ricezione dell'SMS. | Chiedi al destinatario di sbloccare il numero mittente oppure raggiungilo in un altro modo. |
| `30005` | Il numero è sconosciuto e potrebbe non esistere più. | Controlla il numero nei metodi di notifica del destinatario. |
| `30006` | Il numero non può ricevere SMS, per esempio perché è un telefono fisso. | Usa un numero di cellulare per gli SMS oppure raggiungi il destinatario con una telefonata. |
| `30007` | Twilio o l'operatore ha filtrato l'SMS come spam. | Registra il numero mittente presso Twilio per il paese di destinazione, così che gli operatori se ne fidino. |
| `30008` | L'operatore non è riuscito a consegnare l'SMS e non ha detto perché. | Riprova. Se continua a non riuscire, contatta il supporto di Twilio. |
| `30032` | Il numero verde mittente non è ancora verificato. | Verifica il numero verde nella console Twilio. |
| `30034` | Il numero mittente non è registrato per A2P 10DLC, che gli operatori statunitensi richiedono. | Registra il numero mittente per A2P 10DLC nella console Twilio. |

Un codice che non è di Twilio, come lo stato HTTP con cui ha risposto il tuo gateway per SMS e chiamate, viene mostrato così com'è.

## Chiamate

| Stato | Cosa significa |
| --- | --- |
| **In chiamata** | Il provider ha effettuato la chiamata. Cambia non appena il provider comunica come è terminata la chiamata. |
| **Successo** | La chiamata ha ricevuto risposta, e **Visualizza messaggio di stato** indica quanto è durata. Una chiamata che il gateway per SMS e chiamate del server ha preso è **Successo** non appena il gateway la accetta, a meno che il gateway non comunichi come terminano le chiamate. |
| **Chiamata persa** | La chiamata ha squillato a vuoto: nessuno ha risposto. |
| **Occupato** | La linea era occupata, oppure la chiamata è stata rifiutata. |
| **Segreteria telefonica** | La segreteria telefonica ha risposto a una chiamata di reperibilità. **Visualizza messaggio di stato** indica se è stato lasciato un messaggio. |
| **Errore** | Non è stato possibile effettuare o collegare la chiamata. |
| **Saldo insufficiente** | Non è stata effettuata: il saldo del progetto non bastava a pagarla. |
| **Trattenuto** | La persona aveva raggiunto il [limite](/docs/on-call/policies#limitare-sms-e-chiamate-in-una-tempesta-di-avvisi) del progetto, quindi la chiamata non è stata effettuata a parte. Al posto di tutte quelle trattenute parte un unico riepilogo: **Visualizza messaggio di stato** indica quando. |
| **Inviato in un riepilogo** | È stata trattenuta, e un unico riepilogo ha informato la persona di tutte quelle trattenute. **Visualizza messaggio di stato** indica quando. |
| **Saltato** | È stata trattenuta, e nessun riepilogo ha dovuto parlarne: non serviva più a nessuno, oppure è partita la chiamata di reperibilità stessa. |

## WhatsApp e Telegram

Un messaggio WhatsApp è **In coda** mentre OneUptime lo consegna, **Inviati** non appena WhatsApp lo accetta, **Consegnati** non appena raggiunge il telefono, e **Letto** non appena viene aperto, se la persona condivide le conferme di lettura. **Non riuscito** è un messaggio che WhatsApp non è riuscito a consegnare, e **Avviso** uno che ha inviato con un avviso: **Visualizza messaggio di stato** indica cosa ha segnalato WhatsApp. **Errore** e **Saldo insufficiente** significano che non è stato inviato, come per un SMS.

Telegram non segnala più nulla dopo aver preso un messaggio, quindi lo stato **Inviati** di un messaggio Telegram è verde: Telegram lo ha pubblicato nella chat, e questo è il suo ultimo stato.

## Email, push, webhook e aree di lavoro

Queste schede dicono **Successo** o **Errore**, e un'email può dire di più, come spiegato sotto. **Successo** significa che il server di posta ha accettato l'email, il servizio push ha accettato la notifica, l'indirizzo del webhook ha risposto di aver preso la richiesta, oppure l'area di lavoro ha fatto ciò che era richiesto, e una notifica push passa a **Errore** se il servizio push segnala in seguito che non è stata consegnata.

Dove il server legge le email respinte e le segnalazioni di spam del suo servizio di posta (vedi [Leggere le email respinte e le segnalazioni di spam](/docs/emails/email-providers#leggere-le-email-respinte-e-le-segnalazioni-di-spam)), un'email inviata tramite le impostazioni del server stesso va oltre **Successo**: passa a **Consegnati** quando il server di posta del destinatario la prende, a **Respinto** se quel server l'ha rifiutata definitivamente, o a **Segnalato come spam** se il destinatario l'ha segnalata come tale. Un'email che il servizio di posta non ha inviato, o che ha smesso di provare a consegnare, passa a **Errore**. Altrove, e per un'email inviata tramite il server di posta del tuo progetto, **Successo** è il suo ultimo stato.

**Visualizza messaggio di stato** indica perché un messaggio è **Errore** o **Respinto**, come fa **Motivo** nella scheda **Area di lavoro**.

## Quando un SMS resta Inviati

**Inviati** significa che l'operatore ha l'SMS e non ha ancora risposto. La maggior parte degli operatori risponde in pochi secondi o minuti, ma alcuni non lo fanno mai: allora anche Twilio lascia l'SMS su `sent`, come mostrano i suoi log dei messaggi, e OneUptime non può sapere se è arrivato.

Un SMS che resta **Invio in corso** è un'altra cosa: le segnalazioni di Twilio non raggiungono OneUptime. Controlla che Twilio possa raggiungere il tuo server, e cerca nel log del server le righe che iniziano con `Twilio callback refused`: vedi [Integrazione Twilio](/docs/self-hosted/twilio-integration).

## Passi successivi

:::cards
- [Integrazione Twilio](/docs/self-hosted/twilio-integration): Collega Twilio, e lascia che le sue segnalazioni di consegna raggiungano OneUptime.
- [Gateway per SMS e chiamate](/docs/self-hosted/sms-and-call-gateway): Invia SMS e chiamate tramite un gateway tuo.
- [Metriche di consegna delle notifiche](/docs/self-hosted/notification-delivery-metrics): Conta ciò che è stato consegnato in tutta l'installazione.
:::
