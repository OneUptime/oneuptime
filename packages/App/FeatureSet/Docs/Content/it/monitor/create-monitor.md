# Creare un monitor

Un monitor controlla qualcosa che gestite, come un sito web, un'API, un host o un cluster Kubernetes, e vi avvisa quando smette di funzionare. **Crea monitor** chiede prima cosa monitorare, poi cosa controllare e infine con quale frequenza. Tutto, tranne il tipo, il nome e cosa controllare, parte con valori predefiniti adatti alla maggior parte dei monitor.

Per un sito web o un'API, una configurazione guidata vi accompagna invece dal suo indirizzo fino a una chiamata di test: fate clic su **Configurazione guidata** nell'elenco vuoto di **Monitor**, oppure in **Come funziona**. Anche **Crea monitor** la propone, quando scegliete **Sito web** o **API**. Vedete [Sapere quando il tuo sito web o la tua API smette di funzionare](/docs/guides/website-down).

> [!NOTE]
> Per creare un monitor serve il ruolo Proprietario del progetto, Amministratore del progetto, Membro del progetto, Amministratore dei monitor o Membro dei monitor, oppure un ruolo personalizzato con il permesso Create Monitor.

## Cosa monitorare

Il primo passaggio chiede cosa monitorare, dove si trova e come chiamare il monitor.

:::steps
### Aprire Crea monitor

Andate in **Monitor** e fate clic su **Crea monitor**. Il modulo si apre sul primo passaggio, **Cosa monitorare**.

### Scegliere il tipo di monitor

La prima domanda è il **Tipo di monitor**: cosa volete monitorare?

- I sei tipi che si creano più spesso vengono per primi: **Sito web**, **API**, **Ping**, **Porta**, **Certificato SSL** e **Richiesta in arrivo**, per gli heartbeat di cron job e webhook.
- **Altri tipi di monitor** elenca tutti gli altri tipi sotto la loro categoria, come **Infrastruttura** (Kubernetes, Docker, host) e **Telemetria** (log, metriche, tracce). **Manuale**, un monitor di cui impostate voi lo stato, e **Stato della sonda**, che vi avvisa quando una sonda si disconnette, si trovano sotto **Altro**.
- Oppure digitate nella casella di ricerca. Conosce le parole che già usate, come `k8s`, `postgres`, `heartbeat` o `tls`, e **Enter** sceglie il primo risultato.

Il tipo scelto si riduce a una riga. Fate clic su **Cambia** per sceglierne un altro; premete **Escape** durante la scelta per mantenere il tipo che avevate.

### Inserire dove si trova

Un tipo il cui controllo riguarda un indirizzo lo chiede subito dopo il tipo: l'**URL sito web** di un sito web o di un certificato SSL, l'**URL API** di un'API, l'host o l'indirizzo IP da pingare, un host e la sua **Porta**, oppure un server NTP. La casella mostra un esempio. Sotto l'indirizzo di un sito web o di un'API, **Evitare la cache a ogni controllo** spiega come inserirvi un valore che cambia a ogni controllo. Gli altri tipi chiedono dove guardare nel passaggio successivo, come il dominio di un monitor DNS o la connessione di un database.

### Dare un nome al monitor

Compilate il **Nome**. Dopo un indirizzo si compila da solo, ad esempio con `example.com`, finché non ne scrivete uno vostro. Viene usato negli avvisi e nei titoli degli incidenti. **Descrizione** ed **Etichette** sono facoltativi e attendono sotto **Altri campi**. In un progetto che usa Rete c'è anche **Sito di rete**: dice dove si trova il monitor, e [la salute del sito lo conta](/docs/monitor/network-sites#monitor-in-un-sito).

Un monitor **Manuale** non ha bisogno d'altro, quindi **Crea monitor** è su questo passaggio. Per qualsiasi altro tipo, fate clic su **Avanti**.
:::

## Criteri

Il secondo passaggio chiede cosa controllare e decide cosa conta come un problema.

:::steps
### Inserire cosa controllare

Questo passaggio si apre sul resto di ciò che il controllo legge. Un monitor di un indirizzo lo mostra in **Destinazione del monitor**, con ciò che gli serve ancora, come il metodo di richiesta di un'API; gli altri tipi chiedono qui un dominio, una query, un cluster o un filtro di log. Le impostazioni che la maggior parte dei monitor non cambia mai, come i timeout e i nuovi tentativi, sono ripiegate sotto **Altri campi**.

Per un monitor controllato dalle sonde, **Testa il monitor** esegue il controllo una volta prima del salvataggio, su una sonda che controlla il monitor: fate clic su **Esegui test**, oppure scegliete prima un'altra sonda in **Seleziona sonda**. **Risultato del test del monitor** dice quale criterio soddisfa la risposta e cosa ne seguirebbe (lo stato, l'incidente o l'avviso e chi viene avvisato), poi mostra cosa ha trovato la sonda.

### Rivedere i criteri

Sotto, i **Criteri** decidono quando il monitor cambia stato, dichiara un incidente o crea un avviso. Un nuovo monitor parte con criteri adatti alla maggior parte dei monitor, ciascuno ripiegato su una riga che dice cosa controlla e cosa fa. Un nuovo monitor di sito web, per esempio, viene segnato offline e dichiara un incidente quando il sito non risponde o risponde con un codice di stato di errore.

Fate clic su un criterio per aprirlo e modificarlo. **Aggiungi criteri** ne aggiunge uno, aperto e pronto da compilare. Per cambiare l'ordine, trascinate un criterio dalla maniglia alla sua sinistra.

Un monitor di log, tracce, eccezioni o metriche chiede invece di cosa deve informarvi, e imposta una sola regola con parole semplici: cosa osservare, **Quando avvisare** e **Cosa succede**, con un grafico di ciò che la regola avrebbe rilevato. Vedete [Monitor log](/docs/monitor/logs-monitor#creare-un-monitor-log).

### Passare al passaggio successivo

Fate clic su **Avanti**. Niente su questo passaggio viene segnalato come mancante finché non fate clic su **Avanti**.
:::

### Come vengono valutati i criteri

Il risultato di ogni controllo passa per i criteri dall'alto verso il basso, e il primo che corrisponde decide cosa succede. Quel criterio può cambiare lo stato del monitor, dichiarare un incidente, creare un avviso o qualsiasi combinazione dei tre. Uno che non cambia alcuno stato non ne decide nessuno: lo imposta il primo criterio sottostante che corrisponde e cambia lo stato. Quando nessuno corrisponde, il monitor mostra il suo **Stato predefinito del monitor**, impostato sotto **Altri campi** sotto i criteri (**Operativo**, a meno che non ne scegliate un altro).

```mermaid title="Da un controllo a uno stato, un incidente o un avviso"
flowchart TB
    check["Il risultato di un controllo"] --> criteria{"Primo criterio<br/>che corrisponde"}
    criteria -->|"Nessuno corrisponde"| fallback["Stato predefinito del monitor"]
    criteria -->|"Uno corrisponde"| actions
    subgraph actions["Cosa fa quel criterio"]
        direction LR
        status["Cambiare<br/>lo stato"]
        incident["Dichiarare<br/>un incidente"]
        alert["Creare<br/>un avviso"]
    end
```

Gli incidenti e gli avvisi impostati per risolversi automaticamente, come quelli dei criteri predefiniti, si risolvono da soli appena il loro criterio smette di corrispondere. Un monitor controllato da più sonde cambia solo quando le sue sonde concordano: per impostazione predefinita, ogni sonda attiva e connessa deve arrivare allo stesso risultato. Per richiederne meno, impostate **Accordo tra sonde** nella pagina **Configurazione → Sonde e intervallo** del monitor. Per tutto ciò che un criterio può contenere e gli stati che un monitor può mostrare, vedere [Criteri e stati](/docs/monitor/criteria-and-statuses).

## Sonde e intervallo

I monitor controllati dalle sonde terminano con questo passaggio: Sito web, API, Ping, IP, Porta, Certificato SSL, DNS, DNSSEC, NTP, Dominio, Query SQL, Integrità del database, Monitor sintetico, Codice JavaScript personalizzato e Pagina di stato esterna. Le **Sonde** sono le macchine che eseguono i controlli, e le sonde predefinite del vostro progetto partono selezionate. L'**Intervallo di monitoraggio** parte da **Ogni 5 minuti**.

:::steps
### Scegliere le sonde

Mantenete le **Sonde** selezionate o sceglietene altre. Un monitor senza sonde non viene mai controllato. Per controllare qualcosa su una rete privata, eseguite una [sonda personalizzata](/docs/probe/custom-probe) in quella rete e sceglietela qui.

### Scegliere la frequenza dei controlli

Scegliete un **Intervallo di monitoraggio**, da **Ogni minuto** a **Ogni settimana**. Ai monitor Monitor sintetico, Codice JavaScript personalizzato e Certificato SSL vengono offerti intervalli di 5 minuti o più. Una sonda concede a ogni controllo il 90% dell'intervallo: un tentativo fallito viene ripetuto solo se resta il tempo per un altro altrettanto lungo, e un tentativo di un controllo Sito web, API, Ping, IP, Porta o Certificato SSL riceve solo il tempo rimasto quando il suo timeout è più lungo. Una sonda non controlla mai un monitor due volte contemporaneamente: quando un controllo va oltre l'intervallo, il successivo parte appena finisce. Ogni monitor viene controllato nel proprio minuto del suo intervallo, così una sonda non deve controllarli tutti insieme: vedi [Quando controllano le sonde](/docs/monitor/criteria-and-statuses#quando-controllano-le-sonde).

### Creare il monitor

Fate clic su **Crea monitor**. Si apre la pagina del nuovo monitor. Slack e Microsoft Teams lo vengono a sapere una volta che i suoi proprietari e le sue etichette sono stati aggiunti, così una regola di notifica che chiede chi è il proprietario di un monitor, o come è etichettato, ne pubblica il messaggio di creazione, e il suo primo stato segue quel messaggio. Per cambiare in seguito le sue sonde o il suo intervallo, aprite **Configurazione → Sonde e intervallo** su quella pagina.
:::

Tutti gli altri tipi, tranne Manual, vengono creati dal passaggio **Criteri**.

## Partire da un modello o da un link

Un modello di monitor, e i link che creano un monitor in altre parti di OneUptime (su un grafico di metriche, un dispositivo di rete o una regola di rilevamento), aprono **Crea monitor** con il tipo scelto e il resto compilato. Fate clic su **Cambia** per scegliere un tipo diverso. Il modulo di un modello usa lo stesso selettore di tipo: vedete [Modelli di monitor](/docs/monitor/monitor-templates).

Per creare un altro monitor come uno che avete già, fate clic su **Duplica** nel menu della sua riga in **Monitor**, oppure su **Duplica: Monitor** nella sua pagina **Impostazioni**. La copia ha le impostazioni, le dipendenze e le sonde dell'originale, ciascuna attiva o disattivata come lì. Parte con il monitoraggio disattivato, così non avvisa due volte per lo stesso problema. I proprietari e il collegamento a un modello restano nell'originale, e così il suo accesso ai [segreti del monitor](/docs/monitor/monitor-secrets): scegliete anche la copia in ogni segreto usato dai suoi controlli.

Ogni tipo di monitor ha una propria pagina con le sue impostazioni, i suoi criteri predefiniti ed esempi. Buoni posti da cui proseguire:

:::cards
- [Monitor sito web](/docs/monitor/website-monitor): Controllare che una pagina si carichi, e cosa risponde.
- [Monitor API](/docs/monitor/api-monitor): Chiamare un endpoint con un metodo, intestazioni e un corpo.
- [Criteri e stati](/docs/monitor/criteria-and-statuses): Cosa imposta lo stato di ogni monitor.
- [Modelli di monitor](/docs/monitor/monitor-templates): Creare molti monitor da una configurazione e mantenerli allineati.
- [Gruppi di monitor](/docs/monitor/monitor-groups): Riunire più monitor in un unico stato.
- [Incidenti](/docs/incidents/index): Cosa succede dopo che un monitor dichiara un incidente.
:::
