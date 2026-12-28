# Monitor ping

Un monitor ping controlla che un host risponda al ping (richieste di eco ICMP) e misura il tempo di andata e ritorno, la perdita di pacchetti e il jitter. Usatelo per server, router, firewall e altri dispositivi che raggiungete tramite nome host o indirizzo IP.

:::cards
- [Creare il monitor](#creare-un-monitor-ping): Sei passaggi nella dashboard.
- [Opzioni di configurazione](#opzioni-di-configurazione): L'host, il timeout e i nuovi tentativi.
- [Criteri di monitoraggio](#criteri-di-monitoraggio): Raggiungibilità, latenza, perdita di pacchetti e jitter.
- [Risoluzione dei problemi](#risoluzione-dei-problemi): Quando l'host è attivo ma il monitor lo dà offline.
:::

## Come funziona

A ogni controllo una sonda invia cinque richieste di eco all'host, a un quinto di secondo l'una dall'altra. Se torna almeno una risposta, l'host è online, e la sonda registra il tempo medio di andata e ritorno come tempo di risposta, insieme alla perdita di pacchetti, al jitter e alle risposte più veloce e più lenta. Se non torna alcuna risposta, la sonda riprova, fino al numero di nuovi tentativi che consentite. OneUptime passa poi il risultato attraverso i criteri del monitor.

```mermaid title="Un controllo di un host"
flowchart TB
    send["Inviare 5 richieste di eco"] --> reply{"Qualche risposta?"}
    reply -->|"Sì"| measure["Registrare tempo di andata e ritorno,<br/>perdita di pacchetti e jitter"]
    reply -->|"No, tentativi rimasti"| send
    reply -->|"No, tentativi esauriti"| trace["Tracciare il percorso di rete"]
    measure --> criteria["Controllare i criteri"]
    trace --> criteria
```

Quando un controllo fallisce, la sonda traccia anche il percorso verso l'host e ne cerca il nome, e allega quanto trovato al risultato come **Percorso di rete al momento dell'errore**, così potete vedere dove il percorso si è interrotto.

> [!NOTE]
> Alcuni provider di hosting bloccano ICMP sulle macchine su cui gira una sonda. Una sonda che non può inviare ping del tutto si connette invece alla porta TCP `80` dell'host. Un host che accetta o rifiuta la connessione è online, e uno che lì smette di rispondere è offline. In quel caso perdita di pacchetti e jitter non vengono misurati.

Una sonda che ha perso la propria connessione di rete non riporta alcun risultato, quindi non può segnare il vostro host come offline.

## Prima di iniziare

- **Un ruolo che può creare monitor**: Proprietario del progetto, Amministratore del progetto, Membro del progetto, Amministratore dei monitor o Membro dei monitor, oppure un ruolo personalizzato con il permesso Create Monitor.
- **Una sonda che raggiunga l'host**, con ICMP consentito lungo il percorso. Le sonde predefinite del vostro progetto vengono scelte per ogni nuovo monitor. Se un firewall protegge l'host, consentite le richieste di eco ICMP dagli [indirizzi IP delle sonde di OneUptime Cloud](/docs/configuration/ip-addresses). Un host su una rete privata ha bisogno di una [sonda personalizzata](/docs/probe/custom-probe) in quella rete.

## Creare un monitor ping

:::steps
### Iniziare un nuovo monitor

Andate in **Monitor** e fate clic su **Crea monitor**. In **Tipo di monitor**, scegliete **Ping**.

### Inserire l'host

In **Hostname o indirizzo IP**, inserite il nome host o l'indirizzo IPv4 o IPv6 da pingare, come `example.com` o `192.168.1.1`. Inserite solo l'host, senza `http://` né porta.

### Dargli un nome

Il **Nome** si compila con ciò che avete inserito, ad esempio `example.com`. Tenetelo o inseritene uno vostro, come `Core router`, poi fate clic su **Avanti**.

### Testarlo

Fate clic su **Testa il monitor**: il test parte da una sonda che controlla il monitor. Se volete, sceglietene un'altra in **Seleziona sonda**, poi fate clic su **Esegui test**. **Risultato del test del monitor** mostra i tempi di andata e ritorno e la perdita di pacchetti rilevati dalla sonda. Dice anche quale criterio soddisfa la risposta e cosa ne seguirebbe: lo stato, l'incidente o l'avviso, e chi viene avvisato.

### Rivedere i criteri

**Criteri** parte dai [criteri predefiniti](#criteri-predefiniti): offline quando l'host non risponde, online quando risponde. Modificateli se serve, poi fate clic su **Avanti**.

### Scegliere le sonde e creare

Mantenete o cambiate le **Sonde** e l'**Intervallo di monitoraggio** (parte da **Ogni 5 minuti**), poi fate clic su **Crea monitor**. Si apre la pagina del monitor.
:::

## Opzioni di configurazione

| Campo | Predefinito | Cosa inserire |
| --- | --- | --- |
| **Hostname o indirizzo IP** | Nessuno | L'host da pingare, come `example.com`, `192.168.1.1` o `2001:db8::1`. Un nome host viene risolto a ogni controllo, quindi il monitor segue i cambiamenti DNS. |
| **Timeout della richiesta (secondi)** (sotto **Altri campi**) | `5` | Quanto attendere una risposta a ogni tentativo, dopo la sua ultima richiesta di eco. Il massimo è 60 secondi. |
| **Tentativi in caso di errore** (sotto **Altri campi**) | Il predefinito della sonda, di solito `3` | Quante volte ritentare un tentativo fallito. Il massimo è 3. |

**Tentativi in caso di errore** conta i nuovi tentativi _dopo_ il primo, quindi `0` esegue il controllo una volta e `2` fino a tre volte. Se lasciato vuoto, usa il predefinito della sonda: 3, a meno che `PROBE_MONITOR_RETRY_LIMIT` della sonda non dica altro. Ogni errore viene ritentato, timeout compresi, con una pausa di un secondo tra i tentativi. Anche un controllo riuscito le cui risposte hanno impiegato più di 10 secondi viene ricontrollato.

Per sorvegliare un indirizzo IP fisso e mai un nome host, potete usare invece un [monitor IP](/docs/monitor/ip-monitor). Esegue lo stesso controllo.

## Criteri di monitoraggio

I criteri decidono quando l'host conta come online, degradato o offline, e se ciò dichiara un incidente o crea un avviso. Ogni criterio controlla uno o più filtri:

| Filtro | Condizioni | Cosa controlla |
| --- | --- | --- |
| **Online** | **Vero**, **Falso** | Se almeno una richiesta di eco ha ricevuto risposta. |
| **Tempo di risposta (in ms)** | **Maggiore di**, **Minore di**, **Maggiore o uguale a**, **Minore o uguale a** | Il tempo medio di andata e ritorno delle risposte. |
| **Perdita di pacchetti (in %)** | **Maggiore di**, **Minore di**, **Maggiore o uguale a**, **Minore o uguale a** | La quota delle cinque richieste di eco rimaste senza risposta. |
| **Jitter (in ms)** | **Maggiore di**, **Minore di**, **Maggiore o uguale a**, **Minore o uguale a** | La deviazione standard dei tempi di andata e ritorno tra i pacchetti inviati in un controllo. |
| **Timeout della richiesta** | **Vero**, **Falso** | Se il ping è andato in timeout a ogni tentativo. Vale anche per un host segnalato come irraggiungibile, ma non per un ping che la sonda non ha potuto inviare. |

Con due o più filtri, **Condizione di corrispondenza** decide se devono corrispondere **Tutti** o basta **Qualsiasi** filtro. Le **Azioni** di un criterio decidono cosa fa: cambiare lo stato del monitor, creare un avviso, dichiarare un incidente, o più di queste cose.

### Criteri predefiniti

Un nuovo monitor ping parte con due criteri:

- **Offline** — l'host non risponde a nessuna delle richieste di eco, o non è affatto raggiungibile, dopo tutti i nuovi tentativi. Il monitor viene segnato **Offline** e viene creato un incidente chiamato «_nome del monitor_ è offline». L'incidente si risolve da solo quando l'host risponde di nuovo.
- **Online** — l'host risponde. Il monitor viene segnato **Operativo**.

I criteri vengono controllati dall'alto verso il basso, e il primo che corrisponde decide cosa succede. Quando nessuno corrisponde, il monitor mostra il suo stato predefinito: **Operativo**, a meno che non ne scegliate un altro sotto **Altri campi**, sotto i criteri.

Un host che non risponde a nessuna delle richieste di eco ha una perdita di pacchetti del 100%, quindi gli corrisponde anche un criterio su **Perdita di pacchetti (in %)**. Mettetelo sotto il criterio su **Online**, così l'host viene segnato offline e non solo degradato. Se sta sopra, OneUptime controlla comunque per primo il criterio su **Online** quando non torna alcuna risposta.

### Valutare su un periodo di tempo

**Valuta questo criterio su un periodo di tempo** è una casella sotto un filtro, offerta per **Online**, **Tempo di risposta (in ms)**, **Perdita di pacchetti (in %)**, **Jitter (in ms)** e **Timeout della richiesta**. Attivatela per valutare una finestra di controlli passati invece dell'ultimo: scegliete un'aggregazione in **Valuta** e una finestra, da 2 minuti a 24 ore, in **Nell'ultimo periodo di**.

| Aggregazione | Corrisponde quando |
| --- | --- |
| **Media**, **Somma**, **Valore massimo**, **Valore minimo**, **Percentile** | Quel valore, sulla finestra, soddisfa la condizione, come il tempo di risposta p95. Solo filtri numerici. |
| **Tutti i valori** | Ogni controllo nella finestra soddisfa la condizione. |
| **Qualsiasi valore** | Almeno un controllo nella finestra soddisfa la condizione. |
| **Conteggio**, **Percentuale**, **Cambi di stato** | Quanti controlli hanno soddisfatto la condizione, la loro quota o quante volte sono passati dal soddisfarla al non soddisfarla viene confrontato con il numero impostato sotto. |
| **Controllo precedente** | Questo controllo, confrontato con il controllo precedente della sonda come impostato in **Variazione rispetto al controllo precedente**: un tempo di risposta superiore di oltre il 50%, per esempio. Un filtro vero o falso corrisponde al controllo che ha iniziato a soddisfare la condizione. |

L'opzione **Tutti i valori** corrisponde solo quando la finestra è davvero coperta da dati. Un monitor appena creato, o uno i cui controlli hanno smesso di essere registrati, non ha abbastanza storico per dire qualcosa sugli ultimi N minuti, quindi il criterio attende invece di corrispondere sull'unica lettura che ha. **Qualsiasi valore** è l'impostazione per «avvisami appena un singolo controllo supera la soglia» e scatta comunque subito.

**Timeout della richiesta** non è un numero che OneUptime registra, quindi registra se il filtro ha corrisposto a ogni controllo, e valuta la finestra da quella registrazione con **Tutti i valori** o **Qualsiasi valore**. Può anche contarla con **Conteggio**, **Percentuale** o **Cambi di stato**. Con **Controllo precedente**, il filtro corrisponde al controllo in cui ha iniziato a corrispondere.

Scegliete una finestra più lunga dell'intervallo di monitoraggio, così che contenga più controlli: un monitor controllato ogni 5 minuti ha un solo controllo in qualsiasi finestra di 5 minuti.

**Se nessun dato** decide cosa succede finché la finestra non può sostenere il criterio:

| Opzione | Cosa succede | Da usare per |
| --- | --- | --- |
| **Ignore** (predefinito) | Il criterio non corrisponde. | Avvisi a soglia ordinari. |
| **Trigger** | I dati mancanti contano come il problema. | Controlli in cui il silenzio è di per sé un guasto. |
| **Treat As Zero** | La finestra viene confrontata come un singolo zero. | Contatori in cui nessun evento significa davvero zero. |

### Esempi di criteri

| Obiettivo | Filtro | Condizione | Valore |
| --- | --- | --- | --- |
| Offline quando l'host non è raggiungibile | **Online** | **Falso** | — |
| Avvisare quando la latenza è alta | **Tempo di risposta (in ms)** | **Maggiore di** | `200` |
| Segnare l'host degradato su un collegamento con perdite | **Perdita di pacchetti (in %)** | **Maggiore di** | `20` |
| Avvisare in caso di connessione instabile | **Jitter (in ms)** | **Maggiore di** | `30` |

Per avvisare solo quando la latenza resta alta, attivate **Valuta questo criterio su un periodo di tempo** per il filtro del tempo di risposta e scegliete **Tutti i valori** su **5** minuti.

## Risoluzione dei problemi

:::details L'host è attivo, ma il monitor lo dà offline
L'host, o un firewall davanti a esso, non risponde alle richieste di eco ICMP della sonda. Molti server e reti cloud scartano il ping per impostazione predefinita. Consentite le richieste di eco ICMP dalle sonde, oppure sorvegliate invece un servizio sull'host con un [monitor porta](/docs/monitor/port-monitor). **Percorso di rete al momento dell'errore**, sul controllo fallito, mostra fin dove è arrivato il percorso.

Se il risultato del controllo mostra **Controllato con**, la sonda non ha potuto inviare ping e si è connessa invece alla porta TCP `80`. Un host che lì prima rispondeva e ora tace risulta offline. Eseguite il monitor su una sonda che può inviare ping.
:::

:::details Nessuna sonda può controllare questo monitor
Nessuna delle sue sonde può inviare ping, e l'host non risponde nemmeno sulla porta TCP `80`, quindi nulla dice se è raggiungibile. Lo stato del monitor resta l'ultimo registrato, e dopo 15 minuti i suoi proprietari vengono avvisati. La pagina della sonda dice, sotto **Autocontrolli**, perché non può inviare ping. Eseguite il monitor su una sonda che può farlo, oppure ridate a questa i suoi ping: vedete [che cosa serve a una sonda per inviare ping](/docs/probe/custom-probe#che-cosa-serve-a-una-sonda-per-il-ping).
:::

:::details Il controllo fallisce con «This probe could not resolve» per l'host
Il server DNS della sonda non conosce il nome host. Controllate il nome, oppure inserite invece l'indirizzo IP. Un nome che si risolve solo all'interno della vostra rete ha bisogno lì di una [sonda personalizzata](/docs/probe/custom-probe).
:::

:::details Perdita di pacchetti e jitter sono vuoti
Se è vuoto solo il jitter, l'host non ha risposto a nessuna delle richieste di eco: la perdita di pacchetti è del 100%, e senza risposte non c'è jitter.

Se sono vuoti entrambi, la sonda non ha inviato ping. Una sonda che non può inviare ping controlla invece la porta TCP `80`, che non misura né l'una né l'altro. Eseguite il monitor su una sonda autorizzata a inviare ICMP.

Il risultato del controllo lo indica in **Controllato con**, con il motivo della sonda. Per restituire i ping a una [sonda personalizzata](/docs/probe/custom-probe#che-cosa-serve-a-una-sonda-per-il-ping), concedete al suo container `CAP_NET_RAW` o impostate `net.ipv4.ping_group_range`, poi riavviatela; dove la sua rete blocca l'ICMP, consentite l'ICMP in uscita da essa. La pagina della sonda mostra in **Autocontrolli** se può inviare ping. Una sonda globale è gestita da chi gestisce il vostro server OneUptime, non dal vostro progetto, quindi il suo risultato non indica alcun motivo: scegliete un'altra sonda in **Configurazione → Sonde e intervallo**, ad esempio una sonda personalizzata in grado di inviare ping.
:::

## Passaggi successivi

:::cards
- [Monitor IP](/docs/monitor/ip-monitor): Sorvegliare un indirizzo IPv4 o IPv6 fisso.
- [Monitor porta](/docs/monitor/port-monitor): Controllare un servizio sull'host, non solo l'host.
- [Sonde personalizzate](/docs/probe/custom-probe): Pingare host sulla vostra rete.
- [Incidenti](/docs/incidents/index): Cosa succede dopo che il monitor ne dichiara uno.
:::
