# Modelli di monitor

Un modello di monitor è una configurazione di monitor salvata (un tipo, criteri, un intervallo, etichette e valori predefiniti dei campi personalizzati) da cui creare monitor con un clic. I monitor creati da esso, o collegati a esso, restano connessi: modificate il modello, poi sincronizzate la modifica su tutti. Usate i modelli quando molti monitor devono comportarsi allo stesso modo, come lo stesso controllo di salute su ogni servizio, o gli stessi controlli API in produzione e in staging.

:::cards
- [Creare un modello](#creare-un-modello): Quattro passaggi, come Crea monitor.
- [Creare monitor da un modello](#creare-monitor-da-un-modello): Un clic, oppure collegate monitor che avete già.
- [Sincronizzare le modifiche](#sincronizzare-le-modifiche-sui-monitor-collegati): Cosa copia ogni pulsante di sincronizzazione.
- [Spostare monitor in un altro modello](#spostare-monitor-in-un-altro-modello): Un modello migliore, e ogni monitor mantiene la sua cronologia.
- [Mantenere valori propri di ogni monitor](#mantenere-valori-propri-di-ogni-monitor): Proteggere una destinazione o delle intestazioni da una sincronizzazione.
:::

## Come funzionano i modelli

Un modello non sorveglia nulla da solo. I monitor vengono creati da esso, o collegati a esso, e la pagina del modello li elenca come **Monitor collegati**. Quando modificate il modello, nulla cambia su quei monitor finché non sincronizzate: ogni pulsante di sincronizzazione copia una parte del modello su ogni monitor collegato. Ciò che un monitor controlla, come il suo indirizzo, resta suo, e così i campi che proteggete.

```mermaid title="Un modello e i suoi monitor collegati"
flowchart TB
    template["Modello di monitor"] -->|"Crea monitor"| created["Monitor creato<br/>dal modello"]
    existing["Monitor che<br/>avevate già"] -->|"Collega monitor<br/>esistenti"| template
    template -.->|"Pulsanti di<br/>sincronizzazione"| linked
    subgraph linked["Monitor collegati"]
        direction LR
        created
        existing
    end
```

## Prima di iniziare

- **Un ruolo che può creare modelli**: Proprietario del progetto, Amministratore del progetto, Membro del progetto, Amministratore dei monitor o Membro dei monitor, oppure un ruolo personalizzato con il permesso Create Monitor Template. Modificare un modello richiede gli stessi ruoli, o il permesso Edit Monitor Template.
- **Il permesso di aggiornare i monitor collegati.** Una sincronizzazione scrive su ogni monitor collegato a vostro nome, e salta i monitor che i vostri permessi non coprono.

## Creare un modello

:::steps
### Aprire i modelli

Andate in **Monitor → Impostazioni → Modelli** e fate clic su **Crea: Modello di monitor**.

### Dare un nome al modello

In **Informazioni del modello**, inserite un **Nome del modello**, come `Production API Health`. La **Descrizione del modello** è facoltativa. Poi fate clic su **Avanti**.

### Impostare i valori predefiniti del monitor

In **Impostazioni predefinite del monitor**, scegliete il **Tipo di monitor**, con lo stesso selettore di Crea monitor. Se volete, inserite un **Nome predefinito del monitor**; se resta vuoto, ogni monitor prende il nome della risorsa che sorveglia. **Descrizione predefinita del monitor** ed **Etichette** attendono sotto **Altri campi**. Fate clic su **Avanti**.

### Impostare i criteri e l'intervallo

In **Criteri**, compilate cosa controllare e i criteri, come in [Crea monitor](/docs/monitor/create-monitor#criteri). La scheda **Impostazioni di sincronizzazione del modello** in alto vi permette di proteggere i campi dalle sincronizzazioni (vedete [Mantenere valori propri di ogni monitor](#mantenere-valori-propri-di-ogni-monitor)). Per un tipo di monitor controllato dalle sonde, l'ultimo passaggio, **Intervallo**, chiede l'**Intervallo di monitoraggio**. Fate clic su **Crea: Modello di monitor** all'ultimo passaggio.
:::

Il modello viene aggiunto all'elenco. Apritelo per vedere la sua pagina, con una scheda per ogni parte: **Informazioni del modello**, **Impostazioni predefinite del monitor**, **Criteri**, **Intervallo di monitoraggio** (con **Accordo minimo tra sonde**), **Etichette**, **Valori predefiniti dei campi personalizzati** (quando il progetto ha campi personalizzati per i monitor) e **Monitor collegati**. Ogni parte si modifica nella propria scheda, per esempio con **Modifica criteri** o **Modifica intervallo**.

## Creare monitor da un modello

- **Nuovo monitor.** Fate clic su **Crea monitor** nella riga del modello nell'elenco, oppure su **Crea Monitor da modello** nella sua pagina. **Crea monitor** si apre con il tipo e le impostazioni del modello già compilati; cambiate ciò che serve, poi createlo. Il nuovo monitor è collegato al modello.
- **Monitor che avete già.** In **Monitor collegati**, fate clic su **Collega monitor esistenti** e sceglieteli. Con **Usa i criteri e l'intervallo del modello** attivo, prendono i criteri, l'intervallo e l'accordo tra sonde del modello quando vengono collegati; se disattivato, mantengono le loro impostazioni finché non sincronizzate. In entrambi i casi ciascuno mantiene ciò che controlla, come il suo indirizzo. Un monitor collegato a un altro modello passa a questo.

I valori impostati in **Valori predefiniti dei campi personalizzati** vengono scritti su ogni monitor creato dal modello, compresi i monitor che le regole di importazione automatica e le politiche di avviso creano da esso.

## Sincronizzare le modifiche sui monitor collegati

Modificare un modello cambia solo il modello. Per copiare una modifica sui monitor collegati, usate il pulsante di sincronizzazione della scheda che avete modificato. Ogni pulsante indica quanti monitor raggiunge, come **Sincronizza criteri con 3 monitor collegati**, ed è disattivato finché nulla è collegato. Una sincronizzazione non si può annullare.

| Pulsante | Copia su ogni monitor collegato | Lascia invariato |
| --- | --- | --- |
| **Sincronizza criteri con i monitor collegati** | I criteri e le impostazioni del passaggio, come intestazioni della richiesta e timeout, tranne i campi protetti | Ciò che ogni monitor controlla, l'intervallo di monitoraggio, l'accordo minimo tra sonde, il nome, la descrizione, le etichette e i valori dei campi personalizzati |
| **Sincronizza intervallo con i monitor collegati** | L'intervallo di monitoraggio e l'accordo minimo tra sonde | I criteri, il nome, la descrizione, le etichette e i valori dei campi personalizzati |
| **Sincronizza etichette con i monitor collegati** | Le etichette, e nient'altro | Tutto il resto |
| **Sincronizza i campi personalizzati con i monitor collegati** | I campi personalizzati per cui il modello ha un valore predefinito, al posto di quello che ogni monitor aveva | I campi personalizzati che il modello lascia vuoti, e tutto il resto |

Per sincronizzare un solo monitor, fate clic su **Sincronizza dal modello** nella sua riga in **Monitor collegati**. Questo copia i criteri e le impostazioni del passaggio (tranne i campi protetti), l'intervallo di monitoraggio, l'accordo minimo tra sonde e le etichette, e lascia invariati ciò che il monitor controlla, il suo nome, la descrizione e i valori dei suoi campi personalizzati. Per scollegare un monitor, vedete [Scollegare monitor da un modello](#scollegare-monitor-da-un-modello).

Ciò che un monitor controlla è il suo indirizzo e la sua porta, oppure il dominio, il database, l'host o il cluster di cui si occupa. Nella conferma di una sincronizzazione **Mantieni ciò che ogni monitor controlla** è attivo; disattivatelo per copiare anche la destinazione del modello sui monitor, per esempio quando tutti devono controllare un nuovo indirizzo.

Una sincronizzazione di tutti i monitor collegati viene eseguita sul server e mostra il suo avanzamento: quanti monitor sono stati aggiornati, quanti lo erano già, che cosa è stato escluso e perché, e gli incidenti e gli avvisi aperti che ha risolto. Chiudere la finestra non la ferma: la pagina del modello mostra una sincronizzazione ancora in corso.

Una sincronizzazione che toglie i criteri che hanno aperto un incidente o un avviso ancora aperto lo risolve se era impostato per risolversi automaticamente, perché nient'altro potrebbe risolverlo una volta spariti quei criteri: la sua cronologia dice perché, e il riepilogo dice quanti ne sono stati risolti. Una sincronizzazione che mantiene i criteri ma ne toglie l'incidente o l'avviso fa lo stesso. Un incidente o un avviso resta aperto finché i criteri del modello lo contengono ancora, e quello da risolvere a mano resta a voi. Modificare voi stessi i criteri di un monitor, nella dashboard, tramite l'API o con Terraform, fa lo stesso.

### Vedere quali monitor differiscono

Dopo una modifica del modello, o dei criteri o dell'intervallo propri di un monitor, i due differiscono. OneUptime lo dice finché non sono di nuovo uguali:

- **Nella pagina del modello**, sopra la scheda dei criteri o dell'intervallo: quanti monitor collegati differiscono, i loro nomi quando sono cinque o meno, e il pulsante di sincronizzazione.
- **Nella pagina del monitor**, sopra i suoi criteri in **Criteri** e sopra il suo intervallo in **Sonde e intervallo**: il nome del modello e **Sincronizza dal modello**, che copia solo quella parte su questo monitor.

Un monitor può differire di proposito, quindi nulla cambia finché non sincronizzate. Il suo nome, la descrizione, le etichette, i valori dei campi personalizzati e ciò che controlla non contano come differenza.

## Spostare monitor in un altro modello

Quando un modello migliore ne sostituisce un altro, spostate i suoi monitor nel nuovo invece di eliminarli. Ogni monitor mantiene il suo nome, la cronologia di stato, le etichette, i proprietari e gli incidenti, e prende i criteri del nuovo modello.

:::steps
### Selezionare i monitor

Aprite il modello a cui sono collegati ora. In **Monitor collegati**, selezionate i monitor, o tutti. Potete anche selezionare i monitor nell'elenco dei monitor, filtrato per qualsiasi colonna.

### Spostarli

In **Azioni di massa**, fate clic su **Sposta in un altro modello** (nell'elenco dei monitor, **Collega a un modello**). Scegliete il modello.

### Lasciare attive le impostazioni del modello

Lasciate attivo **Usa i criteri e l'intervallo del modello**, così ogni monitor prende subito i criteri, le impostazioni del passaggio, l'intervallo e l'accordo tra sonde del modello. Se disattivato, ognuno mantiene i propri finché non sincronizzate. Poi confermate.
:::

Cosa fa lo spostamento:

- I criteri, l'intervallo e l'accordo tra sonde dei monitor vengono sostituiti da quelli del modello. Un incidente o un avviso aperto che i loro vecchi criteri avevano impostato per risolversi automaticamente viene risolto, e i nuovi criteri ne aprono uno nuovo se il problema è ancora presente. Ogni monitor mantiene ciò che controlla, come il suo indirizzo, il suo database o il suo dispositivo di rete.
- Nomi, descrizioni, cronologia di stato, etichette, proprietari, valori dei campi personalizzati e collegamenti agli incidenti restano come sono.
- Un monitor creato da un'importazione, da una regola di importazione automatica o da una politica di avviso di rete mantiene il modello da cui è stato creato. Quella regola non lo ricrea mai, e una politica di avviso lo lascia andare: non lo elimina né lo sostituisce più, e non dà al suo dispositivo nessun altro monitor, nemmeno quando la politica viene puntata su un altro modello o mentre vi sposta i suoi monitor.
- Un dispositivo ha un monitor per ogni modello. Quando un dispositivo ha già un monitor creato per lui dal nuovo modello, il suo altro monitor viene escluso, e la modifica indica quello che ostacola: eliminate uno dei due, poi spostate di nuovo.
- Un monitor di un tipo diverso da quello del modello viene escluso.

La modifica viene eseguita sul server, fino a 10.000 monitor alla volta, e mostra il suo avanzamento: cosa è stato spostato, cosa è stato escluso e perché, e gli incidenti e gli avvisi aperti che ha risolto. Chiudere la finestra non la ferma: la pagina del modello e l'elenco dei monitor mostrano una modifica ancora in corso, con il suo avanzamento, e l'elenco dei monitor mostra per un'ora anche una conclusa che ha escluso monitor o in cui alcuni non sono riusciti. Fate clic sulla sua riga per riaprirla, con **Mostra avanzamento** mentre è in corso e **Mostra cosa è successo** quando è finita. **Ferma** la ferma prima del monitor successivo, e **Riprova** ritenta i monitor che non sono riusciti o non sono stati raggiunti.

> [!TIP]
> Puntare una regola di importazione automatica su un altro modello dello stesso tipo propone di spostarvi prima i monitor dei suoi dispositivi, e la regola usa il nuovo modello una volta spostati, così nessun dispositivo riceve un secondo monitor. **Salva senza spostare** punta subito la regola sul modello: ogni dispositivo mantiene il suo monitor e riceve accanto quello del nuovo modello.

## Scollegare monitor da un modello

Fate clic su **Scollega dal modello** nella riga di un monitor in **Monitor collegati**, oppure selezionate i monitor lì o nell'elenco dei monitor e usate **Scollega dal modello** in **Azioni di massa**. Scegliete cosa mantengono i monitor:

| Scelta | Cosa fanno i monitor dopo |
| --- | --- |
| **Mantieni le loro impostazioni** | Continuano a controllare e a generare avvisi con i criteri che hanno ora, come monitor autonomi, e non ricevono più gli aggiornamenti del modello. |
| **Rimuovi da essi i criteri del modello** | Continuano a controllare, ma non aprono incidenti né avvisi e non impostano alcuno stato finché non li ricollegate a un modello. Un incidente o un avviso aperto che i loro criteri avevano impostato per risolversi automaticamente viene risolto. |

In entrambi i casi mantengono i loro nomi, la cronologia di stato, le etichette, i proprietari e gli incidenti, e una regola che li ha creati non li ricrea mai.

## Eliminare un modello

Un modello da cui una politica di avviso di rete o una regola di importazione automatica crea i monitor non può essere eliminato: prima puntate la politica o la regola su un altro modello. I monitor di una politica la seguono, e il modulo di una regola propone di spostare i monitor dei suoi dispositivi. Quando ci sono monitor collegati al modello, la sua eliminazione chiede cosa succede a loro:

- **Mantieni le loro impostazioni** (l'opzione predefinita): l'eliminazione li scollega, e continuano a controllare e a generare avvisi con i criteri che hanno.
- **Rimuovi da essi i criteri di questo modello**: ognuno viene scollegato con i suoi criteri rimossi, come sopra, e poi il modello viene eliminato. Quando un monitor resta collegato, ad esempio uno che i vostri permessi non coprono, il modello viene mantenuto, e la finestra indica quanti.

Per spostare invece i monitor in un altro modello, usate **Sposta in un altro modello** prima di eliminarlo.

## Mantenere valori propri di ogni monitor

Una sincronizzazione dei criteri copia anche le impostazioni del passaggio, come intestazioni della richiesta e timeout, a meno che non proteggiate quei campi. Proteggete un campo per far sì che ogni monitor collegato mantenga il proprio valore. Proteggete anche ciò che i monitor controllano, come **Destinazione del monitor**, quando nessuna sincronizzazione deve mai sostituirlo.

:::steps
### Aprire il modello

Andate in **Monitor → Impostazioni → Modelli** e aprite il modello.

### Modificarne i criteri

Nella scheda **Criteri**, fate clic su **Modifica criteri**.

### Proteggere i campi

In **Impostazioni di sincronizzazione del modello**, spuntate **Non sincronizzare questo campo** accanto a ogni campo che volete mantenere sui monitor collegati.

### Salvare

Salvate le modifiche. La scheda **Criteri**, e la conferma di entrambe le sincronizzazioni qui sotto, elencano i campi protetti.

### Sincronizzare

Usate **Sincronizza criteri con i monitor collegati**, oppure **Sincronizza dal modello** su un singolo monitor collegato.
:::

Per esempio, proteggete **Destinazione del monitor** e **Intestazioni della richiesta** su un modello API. I monitor di produzione e di staging mantengono i propri URL e intestazioni, mentre entrambi ricevono i criteri aggiornati del modello e le altre impostazioni non protette.

Le opzioni disponibili dipendono dal tipo di monitor. Comprendono destinazioni e porte, opzioni delle richieste HTTP, connessioni ai database, impostazioni DNS, selettori dell'infrastruttura e query di telemetria. Le credenziali correlate, come un certificato client e la sua chiave privata, vengono mantenute insieme.

### Come si comportano le esclusioni

- I campi spuntati mantengono il valore attuale di ogni monitor esistente, compreso un valore vuoto o non impostato. Le intestazioni della richiesta e le altre raccolte vengono conservate per intero.
- I campi non spuntati continuano a sincronizzarsi dal modello. Togliete la spunta a un campo protetto e salvate per copiarne il valore del modello alla sincronizzazione successiva.
- Le esclusioni valgono per le sincronizzazioni in blocco e per quelle singole. Sono salvate sul modello, non scelte di volta in volta a ogni sincronizzazione.
- I nuovi monitor partono comunque con i valori dei campi del modello. Le esclusioni riguardano solo la sincronizzazione dei monitor esistenti.
- I criteri si sincronizzano sempre. Una sincronizzazione dei soli criteri lascia invariati l'intervallo di monitoraggio, le etichette e le altre impostazioni a livello di monitor.
- I modelli esistenti non hanno esclusioni di campi finché non le configurate. I monitor di dispositivi di rete continuano a mantenere automaticamente il proprio collegamento al dispositivo, e i monitor Ping, IP, Porta e NTP che un'importazione del rilevamento di rete ha creato per i dispositivi continuano a controllare l'indirizzo di ciascun dispositivo. I monitor Sito web, API e Certificato SSL che ha creato mantengono l'indirizzo di ciascun dispositivo come host del loro URL e prendono lo schema, la porta e il percorso del modello.

Per i modelli con più passaggi, ciò che ogni monitor mantiene viene abbinato tramite gli ID dei passaggi. Anche i monitor a passaggio singolo creati in modo indipendente possono ricevere un modello a passaggio singolo. Un monitor i cui passaggi non si possono abbinare resta com'è, e la sincronizzazione lo dice, così un passaggio nuovo o riordinato non può copiare per errore la destinazione o le credenziali di un altro passaggio.

> [!IMPORTANT]
> Prima di cambiare il tipo di monitor di un modello salvato (con **Modifica valori predefiniti del monitor**), rimuovete in **Modifica criteri** le esclusioni che non si applicano al nuovo tipo. Tutte le esclusioni di un modello devono esistere per il suo tipo di monitor.

## Configurazione tramite API

Ogni passaggio del modello accetta un array `doNotSyncFields` nel suo oggetto `MonitorStep.value`. Per un monitor API, proteggete la sua destinazione e l'intera raccolta di intestazioni con:

```json title="monitorSteps (estratto)"
{
  "_type": "MonitorSteps",
  "value": {
    "monitorStepsInstanceArray": [
      {
        "_type": "MonitorStep",
        "value": {
          "id": "<step id>",
          "doNotSyncFields": ["monitorDestination", "requestHeaders"]
        }
      }
    ]
  }
}
```

Omettete l'array o impostatelo a `[]` per sincronizzare tutte le impostazioni del passaggio supportate. I nomi di campo non supportati e i campi che non si applicano al tipo di monitor del modello vengono rifiutati. L'array del modello controlla la sincronizzazione; metadati simili su un monitor collegato non lo sostituiscono.

Una sincronizzazione tramite l'API (`POST /api/monitor-template/<template id>/sync-to-linked-monitors`, o `/sync-to-monitor/<monitor id>` per un solo monitor) sostituisce anche ciò che i monitor controllano, a meno che il suo corpo non contenga `"keepOwnTargets": true`. Viene rifiutata prima di aggiornare qualsiasi monitor quando i passaggi di un monitor non si possono abbinare.

:::details Nomi di campo per doNotSyncFields, per tipo di monitor
| Tipo di monitor | Nomi di campo |
| --- | --- |
| Sito web, API, Ping, IP, Porta, Certificato SSL, NTP | `monitorDestination`, `requestTimeoutInMs`, `retryCount` |
| Solo API | `requestHeaders`, `requestType`, `requestBody` |
| Sito web e API | `doNotFollowRedirects`, `allowSelfSignedCertificates`, `tlsClientAuthentication` (il certificato client, la chiave e la passphrase insieme) |
| Porta, NTP | `monitorDestinationPort` (la porta di un monitor porta e il suo controllo LDAP insieme) |
| Monitor sintetico, Codice JavaScript personalizzato | `customCode` |
| Monitor sintetico | `browserTypes`, `screenSizeTypes`, `retryCountOnError` |
| DNS | `dnsMonitor.queryName`, `dnsMonitor.recordType`, `dnsMonitor.resolver` (il server DNS e la porta insieme), `dnsMonitor.timeout`, `dnsMonitor.retries` |
| Dominio | `domainMonitor.domainName`, `domainMonitor.lookupMethod`, `domainMonitor.timeout`, `domainMonitor.retries` |
| DNSSEC | `dnssecMonitor.domainName`, `dnssecMonitor.resolvers`, `dnssecMonitor.checkNameserverConsistency`, `dnssecMonitor.signatureExpiryWarningDays`, `dnssecMonitor.timeout`, `dnssecMonitor.retries` |
| Query SQL | `sqlMonitor.connection`, `sqlMonitor.connectionTimeoutInMs`, `sqlMonitor.statementTimeoutInMs`, `sqlMonitor.query`, `sqlMonitor.maxRows` |
| Integrità del database | `databaseMonitor.connection`, `databaseMonitor.connectionTimeoutInMs`, `databaseMonitor.statementTimeoutInMs`, `databaseMonitor.enabledMetricGroups` |
| Pagina di stato esterna | `externalStatusPageMonitor.statusPageUrl`, `externalStatusPageMonitor.provider`, `externalStatusPageMonitor.components`, `externalStatusPageMonitor.timeout`, `externalStatusPageMonitor.retries` |
| Log, Eventi di sicurezza, Tracce, IA / LLM, Metriche, Eccezioni, Profili | `logMonitor`, `securityEventsMonitor`, `traceMonitor`, `llmMonitor`, `metricMonitor`, `exceptionMonitor`, `profileMonitor` (l'intera configurazione del monitor) |
| Stato della sonda | `probeStatusMonitor.probeIds` |

I monitor dell'infrastruttura (Kubernetes, Container Docker, Host, Container Podman, Proxmox, OpenStack, VMware, XCP-ng, Docker Swarm, Ceph, Array di storage, Dispositivo IoT) offrono il loro selettore di risorse, i filtri (tutti tranne Host), le query delle metriche e la finestra temporale della query. I loro nomi sono elencati in **Impostazioni di sincronizzazione del modello** su un modello di quel tipo.
:::

## Risoluzione dei problemi

:::details Un monitor collegato non fa ciò che dice il suo modello, come aprire un incidente
Il monitor ha ancora i criteri di prima della modifica del modello. La sua pagina **Criteri** lo dice: fate clic lì su **Sincronizza dal modello**, oppure sincronizzate tutti i monitor collegati dalla pagina del modello.
:::

:::details Una sincronizzazione ha escluso dei monitor
La finestra nomina ciascuno e dice perché, di solito perché i vostri permessi non lo coprono. Chiedete a qualcuno che può aggiornare ogni monitor collegato di eseguire di nuovo la sincronizzazione: ciò che è già aggiornato resta com'è.
:::

:::details Una sincronizzazione esclude un monitor con «a template step cannot be matched to an existing monitor step»
Il monitor mantiene qualcosa di suo, e non è stato possibile capire a quale dei suoi passaggi appartenga, quindi è rimasto com'era. Date ai passaggi del modello gli stessi ID dei passaggi del monitor, oppure usate un modello a passaggio singolo con monitor a passaggio singolo.
:::

:::details I pulsanti di sincronizzazione sono disattivati
Nessun monitor è ancora collegato al modello. Create un monitor da esso, oppure fate clic su **Collega monitor esistenti** in **Monitor collegati**.
:::

:::details Uno spostamento esclude un monitor: «Il dispositivo per cui è stato creato questo monitor ha già un monitor collegato a questo modello»
Il dispositivo ha un monitor creato per lui dal modello verso cui state spostando, di solito perché una regola di importazione automatica è stata puntata su quel modello prima dello spostamento. Eliminate quello che non vi serve (quello più recente ha meno cronologia), poi spostate di nuovo.
:::

:::details Dopo che una regola di importazione automatica è passata a un nuovo modello, i dispositivi hanno due monitor
La regola è stata salvata con **Salva senza spostare**, o puntata sul modello prima che il suo modulo proponesse di spostarli, e ha dato a ogni dispositivo il monitor del nuovo modello accanto a quello che aveva. Eliminate i nuovi monitor, poi spostate quelli vecchi nel nuovo modello: mantengono la loro cronologia, e la regola non ne ricrea nessuno.
:::

:::details Il salvataggio fallisce con «Unsupported do not sync field»
Un nome in `doNotSyncFields` non è un campo del tipo di monitor del modello. Confrontatelo con i nomi di campo qui sopra.
:::

## Passaggi successivi

:::cards
- [Creare un monitor](/docs/monitor/create-monitor): Il modulo che un modello compila.
- [Monitor API](/docs/monitor/api-monitor): Le impostazioni che un modello API porta con sé.
- [Segreti del monitor](/docs/monitor/monitor-secrets): Condividere credenziali tra monitor senza copiarle.
- [Passaggi del monitor in Terraform](/docs/terraform/monitor-steps): Gestire i monitor e i loro passaggi come codice.
:::
