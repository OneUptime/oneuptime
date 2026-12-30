# Monitor dispositivi di rete

Monitora switch, router, firewall, access point, PDU, telecamere e stampanti: tutto ciò che ha un indirizzo sulla tua rete, che parli SNMP oppure no.

Aggiungi un dispositivo con il suo indirizzo e una sonda, e la sonda gli invia un ping a intervalli regolari: il dispositivo ottiene uno stato attivo o inattivo, un posto sulla mappa della rete e un voto nella salute del suo sito. Dagli credenziali SNMP e la stessa sonda esegue anche un walk SNMP: le interfacce e le ottiche al loro interno, l'inventario hardware, i vicini LLDP e CDP e gli OID di salute. Aggiungi un monitor, o una policy di avviso per un'intera flotta, e i suoi polling e i suoi trap aprono incidenti e avvisi.

:::cards
- [Aggiungere un dispositivo](#aggiungere-un-dispositivo-di-rete): Il suo indirizzo e una sonda, in una sola pagina.
- [Rilevare una rete](#rilevare-i-dispositivi-con-una-scansione-di-rete): Scansiona un intervallo di indirizzi e importa ciò che risponde.
- [Leggere i dispositivi via SNMP](#credenziali-snmp-e-profili-di-credenziali): Interfacce, ottiche, inventario e salute.
- [Ricevere avvisi](#avvisi): Un monitor per un dispositivo, una policy per una flotta.
- [Vedere la mappa](#topologia-della-rete): Vicini disegnati in tempo reale, esportati in PDF.
- [Risolvere un problema](#risoluzione-dei-problemi): Dispositivi in sospeso, walk che falliscono, trap che non arrivano.
:::

## Come funziona

```mermaid title="Come viene sorvegliato un dispositivo di rete"
flowchart TB
    Probe["Sonda sulla rete<br/>del dispositivo"]
    Device["Dispositivo di rete"]
    Data["Stato, metriche,<br/>interfacce, mappa"]
    Monitor["Monitor del<br/>dispositivo di rete"]
    Policy["Policy di avviso"]
    Incident["Incidente o avviso"]
    Probe -->|"Ping, a<br/>ogni polling"| Device
    Probe -->|"Walk SNMP, con<br/>credenziali"| Device
    Device -->|"Trap<br/>SNMP"| Probe
    Device --> Data
    Data --> Monitor
    Policy --->|"Crea e mantiene"| Monitor
    Monitor -->|"Criterio soddisfatto"| Incident
```

Il dispositivo e il monitor svolgono compiti diversi:

| Parte | Cosa fa | Quando ti serve |
| --- | --- | --- |
| Il dispositivo | La sua sonda lo interroga secondo la pianificazione del dispositivo stesso. Ogni polling registra la raggiungibilità, il tempo di andata e ritorno del ping e la perdita di pacchetti; un polling con credenziali SNMP legge anche l'identità, le interfacce, i vicini e gli OID di salute del dispositivo. | Sempre: il dispositivo è ciò che aggiungi. |
| Un monitor | Valuta i criteri su ogni risultato di polling e su ogni trap del dispositivo, e apre incidenti e avvisi. | Solo per incidenti e avvisi. Stato, inventario, grafici e mappa non hanno bisogno di un monitor. |

## Prima di iniziare

- **Una sonda in grado di raggiungere il dispositivo.** La sonda invia il ping e il walk al dispositivo dalla propria rete, quindi un dispositivo con un indirizzo privato richiede una [sonda personalizzata](/docs/probe/custom-probe) all'interno di quella rete: una sonda su internet pubblico non può raggiungerlo.
- **SNMP, per avere più del ping.** Facoltativo. Una community string v1 o v2c, o un utente SNMPv3, configurati sul dispositivo, con UDP 161 aperto dalla sonda. Senza, il dispositivo riceve solo il ping.
- **Trap, syslog e flussi.** Facoltativo. La sonda riceve i trap SNMP su UDP 162, il syslog su UDP e TCP 5140 e i record di flusso su UDP 2055, 4739 e 6343: apri queste porte dai tuoi dispositivi verso la sonda.

## La panoramica della rete

**Rete → Panoramica** è il punto in cui si apre l'area Rete, e comincia dalla risposta: una frase che dice se la tua rete è in salute e, quando non lo è, cosa non va, partendo dalla notizia peggiore.

| Cosa dice | Quando |
| --- | --- |
| **3 dispositivi non sono attivi** | La sonda o il monitor di un dispositivo non riesce a raggiungerlo. |
| **2 siti richiedono attenzione** | Ogni dispositivo risponde, ma la salute di un sito non è operativa. |
| **5 interfacce non sono attive** | Ogni dispositivo risponde, ma alcune porte sono spente. |
| **2 dispositivi non riportano i loro dettagli** | Rispondono al ping, ma il loro walk SNMP fallisce, quindi interfacce e salute non vengono aggiornate: di solito sono le credenziali. |
| **In attesa del primo controllo** | Sono stati aggiunti dispositivi e la loro sonda non li ha ancora controllati. |
| **Tutti i 40 dispositivi sono attivi** | Ogni dispositivo risponde. I dispositivi ancora in attesa del primo controllo sono contati su una riga a parte. |

Sotto, una riga dice se qualcosa apre un incidente quando un dispositivo diventa inattivo: quante [policy di avviso](#policy-di-avviso) sono attive, oppure un link **Configura gli avvisi** quando non ce n'è nessuna. I pulsanti **Aggiungi dispositivo** e **Discover Devices** accanto aprono quei moduli, e i riquadri e gli elenchi più in basso riportano il dettaglio: i dispositivi e i siti che richiedono attenzione, la flotta per produttore e le scansioni recenti.

Finché non è stato aggiunto nulla, la panoramica ti guida invece in tre passaggi. **Metti una sonda nella tua rete**: una sonda esegue il ping e il walk dei tuoi dispositivi dall'interno della loro rete, quindi **Aggiungi una sonda** ne nomina una, mostra il comando che la avvia e la osserva connettersi. **Aggiungi i tuoi dispositivi**: **Rileva dispositivi** scansiona un intervallo di indirizzi perché tu scelga cosa aggiungere, ideale per un'intera rete o un nuovo sito, e **Aggiungi un singolo dispositivo** ne aggiunge uno tramite il suo indirizzo IP o hostname. **Ricevi un avviso quando un dispositivo diventa inattivo**: **Configura gli avvisi** apre le [policy di avviso](#policy-di-avviso), dove la policy consigliata è a un clic. Su OneUptime Cloud, [aggiungere una sonda](/docs/probe/custom-probe) richiede il piano Growth: al di sotto, il passaggio lo dice e rimanda invece alle impostazioni di fatturazione, e le sonde di OneUptime su Internet possono comunque controllare i dispositivi con un indirizzo pubblico.

Il menu Rete tiene in vista ciò che apri ogni giorno: **Panoramica**, **Dispositivi**, **Siti**, **Mappa**, **Traffico**, **Eventi** e **Rilevamento**. Il resto è raccolto in sezioni, e una sezione si apre da sola su una qualsiasi delle sue pagine:

| Sezione | Pagine |
| --- | --- |
| **Topologia** | **Topologia del dispositivo**, **Dispositivi rilevati**, **Matrice di latenza**, **Collegamenti del sito**, **Collegamenti del dispositivo** |
| **Regole** | **Regole di importazione automatica**, **Regole di assegnazione dei siti**, **Regole di denominazione**, **Regole del proprietario**, **Regole etichette**, **Regole dei collegamenti**, **Log di audit** |
| **Impostazioni** | **Policy di avviso**, **Credenziali SNMP**, **Ruoli dei dispositivi**, **Tipi di sito**, **Nomi indirizzo**, **Modelli di raccolta OID** |
| **Avanzato** | **Walk SNMP**, **Dispositivi archiviati** |

## Aggiungere un dispositivo di rete

:::steps
### Aprire l'elenco dei dispositivi
Vai su **Rete → Dispositivi** e fai clic su **Aggiungi dispositivo**. **Aggiungi dispositivo** nella **Panoramica** di Rete apre lo stesso modulo.

### Digitare l'indirizzo del dispositivo
In **Nome host**, digita il suo indirizzo IP o hostname. Lascia vuoto **Nome** per dare al dispositivo il nome del suo hostname.

### Controllare il sito e la sonda
Scegli il **Sito** in cui si trova il dispositivo, se usi i siti. **Sonda** si compila da sola con la sonda predefinita del sito, o con l'unica sonda personalizzata del progetto; assicurati che sia una sonda in grado di raggiungere il dispositivo.

### Aggiungere il dispositivo
Fai clic su **Aggiungi dispositivo**. Entro un paio di minuti la sonda invia un ping al dispositivo e il suo stato diventa **In servizio** o **Fuori servizio**. Con le credenziali SNMP, anche la sua panoramica si riempie con l'identità, le interfacce e la salute del dispositivo dopo il primo walk riuscito.
:::

Il modulo è una sola pagina — l'hostname, un nome, il sito e la sonda — con **SNMP** e **Altri campi** chiusi sotto. Non chiede nulla su come viene monitorato il dispositivo: ogni dispositivo che aggiungi è interrogato dalla sua sonda, e l'[override con monitor associato](#loverride-con-monitor-associato) si trova nella pagina **Impostazioni** del dispositivo per i pochi dispositivi che ne hanno bisogno.

I dettagli di un dispositivo — nome, descrizione, ruolo, sito, etichette e indirizzi — si modificano poi in un unico punto: la scheda **Device Settings** nella sua pagina **Impostazioni**. La scheda **Dettagli del dispositivo** nella sua panoramica li mostra, con un link **Modifica nelle impostazioni**.

### Il dispositivo

| Campo | Descrizione | Obbligatorio |
| --- | --- | --- |
| Hostname | L'indirizzo IP o l'hostname a cui la sonda invia il ping, e su cui esegue il walk SNMP quando il dispositivo ha le credenziali. | Sì |
| Nome | Un nome descrittivo, come core-switch-01. Lascialo vuoto e il dispositivo prende il nome del suo hostname. L'API fa lo stesso: un dispositivo creato senza nome prende il nome del suo hostname. | No |
| Site | Il [sito di rete](/docs/monitor/network-sites) in cui si trova il dispositivo. La salute del sito si ricava dai suoi dispositivi e monitor, e un sito con una sonda predefinita compila la sonda qui sotto. | No |
| Sonda | La sonda che invia il ping a questo dispositivo, esegue il walk SNMP quando ha le credenziali e riceve i suoi trap, il suo syslog e i suoi [record di flusso](/docs/monitor/network-traffic). Deve raggiungere il dispositivo direttamente: una sonda su internet pubblico non può raggiungere un indirizzo privato. | Sì |

**Sonda** si compila da sola quando può: un progetto con esattamente una sonda personalizzata parte da quella, e la scelta di un sito la sostituisce con la [sonda predefinita del sito](/docs/monitor/network-sites#valori-predefiniti-di-monitoraggio). Non sovrascrive mai una sonda che hai scelto tu. Imposta una sonda predefinita sui tuoi siti e potrai aggiungere un dispositivo con il solo indirizzo. Un progetto senza una sonda propria lo vede scritto sotto il campo: **Aggiungi una sonda** accanto apre la finestra della panoramica in una nuova scheda, così il modulo resta come l'hai lasciato, e le sonde del progetto compaiono per prime nell'elenco, sotto **Le tue sonde**.

### Altri campi (chiusi)

| Campo | Descrizione | Obbligatorio |
| --- | --- | --- |
| Descrizione | Testo libero. | No |
| Device Role | Switch di core, switch di accesso, firewall e così via. Stabilisce il livello del dispositivo sulla mappa, la forma e l'icona con cui la mappa lo disegna, e delimita le policy di avviso. | No |
| Indirizzo MAC | Il MAC del dispositivo stesso. La mappa lo usa per collocare un dispositivo che non parla né LLDP né CDP sulla porta dello switch che lo ha appreso; vedi [Dispositivi solo ping e la loro porta dello switch](#dispositivi-solo-ping-e-la-loro-porta-dello-switch). Di solito viene appreso per te dalla tabella ARP di un router. | No |
| Crea anche un monitor Ping per gli incidenti | La sonda invia già il ping al dispositivo e gli assegna uno stato; un monitor Ping è ciò che trasforma i ping falliti in un incidente. Selezionalo e al salvataggio ne viene creato uno sull'hostname, associato al dispositivo. Conta per il tuo piano, e i suoi incidenti restano disattivati finché non li attivi dalla pagina del monitor. | No |

Selezionare la casella del monitor Ping mostra **Ping from probes**, le sonde proprie del monitor. Devono raggiungere la rete del dispositivo; lascia il campo vuoto per usare le sonde predefinite del progetto. Per ricevere avvisi su molti dispositivi insieme, usa invece le [policy di avviso](#policy-di-avviso).

### SNMP (chiuso, facoltativo)

Lascialo chiuso e il dispositivo riceve solo il ping: la sezione chiusa lo dice in una frase. Il dispositivo ottiene comunque uno stato dal suo primo polling e resta nel suo sito e sulla mappa, ma non ha interfacce, inventario né OID di salute finché non ha le credenziali. Apri la sezione per digitare una community string o un utente v3, o per scegliere un profilo di credenziali salvato.

:::tabs
@tab SNMP v1 / v2c
| Campo | Descrizione | Obbligatorio |
| --- | --- | --- |
| Versione SNMP | V1, V2c o V3. | Sì, parte da V2c |
| SNMP Community String | La community string v1 o v2c, come `public`. | No: vuota significa solo ping |
| SNMP Port | La porta UDP su cui è in ascolto l'agente. Se resta a 161, vale la porta del profilo di credenziali che il dispositivo usa. | No, 161 per impostazione predefinita |
| SNMP Credential Profile | Un insieme di credenziali salvato da usare invece di digitare qui le credenziali. | No |
@tab SNMPv3
| Campo | Descrizione | Obbligatorio |
| --- | --- | --- |
| SNMP v3 Security Level | No Auth, No Priv; Auth, No Priv; oppure Auth, Priv. | Sì |
| SNMP v3 Username | Il nome di sicurezza (utente) configurato sul dispositivo. | Sì: vuoto significa solo ping |
| SNMP v3 Authentication Protocol | MD5, SHA, SHA-256 o SHA-512. | Con autenticazione |
| SNMP v3 Authentication Key | La passphrase di autenticazione. | Con autenticazione |
| SNMP v3 Privacy Protocol | DES, AES o AES-256. | Con privacy |
| SNMP v3 Privacy Key | La passphrase di privacy (cifratura). | Con privacy |
| SNMP v3 Context | Solo per un agente che risponde per più dispositivi a uno stesso indirizzo, ciascuno nel proprio contesto: il `VF:128` di uno switch logico Brocade. | No |
:::

Le credenziali digitate sul dispositivo prevalgono su un profilo di credenziali scelto accanto a esse, e anche il sito del dispositivo può avere un profilo predefinito. Le credenziali di un profilo sono cifrate a riposo. Anche le credenziali digitate su un dispositivo sono cifrate a riposo, e sono protette dagli stessi permessi di lettura.

## Modificare molti dispositivi insieme

Una scansione di rilevamento della rete di un cliente porta dentro decine di dispositivi che appartengono a un solo sito, condividono un ruolo e provengono da un solo produttore. Non li apri uno a uno: selezionali nell'elenco **Dispositivi**, spuntando le righe o selezionando tutti i dispositivi che corrispondono ai filtri, e apri **Azioni di massa**.

| Azione | Cosa fa |
| --- | --- |
| **Imposta sito** / **Rimuovi dal sito** | Sposta ogni dispositivo selezionato nel sito che scegli, dove conta per la salute del sito; un dispositivo senza una sonda propria prende la sonda predefinita del sito. **Rimuovi dal sito** li toglie dai loro siti. Un dispositivo che corrisponde a una regola di assegnazione dei siti torna nel sito della regola al polling successivo, quindi per i dispositivi che il rilevamento continua a trovare aggiungi piuttosto una regola in **Rete → Regole → Regole di assegnazione dei siti**; la finestra **Imposta sito** rimanda lì. |
| **Imposta ruolo del dispositivo** / **Rimuovi ruolo del dispositivo** | Assegna lo stesso ruolo a ogni dispositivo selezionato, come i venti switch che sono tutti «Access Switch». I ruoli sono quelli del progetto, in **Rete → Impostazioni → Ruoli dei dispositivi**, a cui rimanda la finestra. **Rimuovi ruolo del dispositivo** ricava di nuovo il ruolo di ogni dispositivo dalla sua identità SNMP. |
| **Crea monitor** | Dà a ogni dispositivo selezionato un monitor dal modello che scegli, come fa un'importazione: il monitor di un modello per dispositivi di rete legge le interrogazioni del dispositivo, e quello di un modello Ping, IP, Porta o NTP controlla l'indirizzo del dispositivo stesso. Un dispositivo che ha già un monitor da quel modello, o uno dello stesso tipo che controlla la stessa cosa, lo mantiene e non ne riceve un secondo. |
| **Applica modello del produttore** | Aggiunge gli OID di salute e le tabelle SNMP di un [modello del produttore](#modelli-di-salute-dei-produttori) a ogni dispositivo selezionato. **In base al produttore di ogni dispositivo**, la prima scelta della finestra, sceglie il modello di ciascun dispositivo da ciò che riporta il suo walk SNMP, così una selezione mista riceve ovunque quello giusto; oppure scegli un solo modello per tutti. |

Ogni azione è una finestra e un salvataggio per l'intera selezione, e ogni dispositivo passa per gli stessi controlli di una modifica nella sua pagina Impostazioni: i permessi, l'ambito di etichette e proprietari del tuo ruolo e i limiti su ciò che un dispositivo può raccogliere.

**Applica modello del produttore** mostra cosa farà prima di fare qualsiasi cosa: quanti dispositivi ricevono quale modello, e quanti ne lascia invariati e perché. Aggiunge a ciò che ogni dispositivo già raccoglie e non rimuove nulla, e un dispositivo che ha già tutto il contenuto del modello non viene riscritto. Lascia invariati un dispositivo basato su un monitor (nulla lo interroga), un dispositivo collegato a un [OID Collection Template](#modelli-di-raccolta-oid) (è il modello a decidere cosa raccoglie, quindi aggiungi lì gli OID del produttore) e, nell'abbinamento, un dispositivo non ancora sottoposto a walk SNMP o il cui produttore non ha un modello.

**Crea monitor** viene eseguito sul server, fino a 5.000 dispositivi alla volta, e chiudere la sua finestra non lo ferma. La finestra conta i monitor man mano che ciascuno viene creato, viene trovato già presente o fallisce, e **Ferma** interrompe l'esecuzione dopo il dispositivo che sta ricevendo il suo monitor. **Riprova** ritenta solo i dispositivi per cui la creazione non è riuscita, ed eseguirlo di nuovo sugli stessi dispositivi non crea nulla due volte. Un dispositivo che prende il proprio stato da un monitor associato non riceve un monitor per dispositivi di rete, perché nulla lo interroga. Ogni monitor conta nel tuo piano: se il piano non ha più spazio l'esecuzione non parte, e se si riempie a metà, i dispositivi rimasti vengono elencati tra quelli che non hanno ricevuto alcun monitor, con il motivo, da riprovare quando c'è di nuovo spazio.

Al termine, un'azione elenca quanti dispositivi sono cambiati, quali hanno fallito e perché — un dispositivo che il tuo ruolo non può modificare, un elenco oltre il suo limite — e quali non ha cambiato e perché: un dispositivo che era già in quel sito o in quel ruolo, o uno che il modello del produttore lascia invariato.

Le altre azioni di massa sono descritte dove servono: **Set OID Collection Template** in [OID Collection Templates](#modelli-di-raccolta-oid), **Walk SNMP** in [Eseguire il walk di molti dispositivi insieme](#eseguire-il-walk-di-molti-dispositivi-insieme), **Set SNMP Credential Profile**, **Switch to Probe Polling** e **Create Ping Monitors** in [In blocco](#in-blocco), e **Shorten Names to Hostname** in [Come vengono chiamati i dispositivi rilevati](#come-vengono-chiamati-i-dispositivi-rilevati).

## Cosa fa davvero un polling

Ogni polling di un dispositivo interrogato dalla sonda è un ping. Quando il dispositivo ha credenziali SNMP utilizzabili, la sonda esegue anche un walk SNMP completo. I due procedono in parallelo e il walk non aspetta mai il ping, quindi un apparato SNMP dietro un'ACL che scarta l'ICMP risulta comunque **In servizio**.

La sonda esegue il ping dei dispositivi IPv4 i cui polling iniziano insieme da un unico processo `fping`, con i due echo a un secondo di distanza che `ping` invierebbe a ciascuno. Un dispositivo che non risponde a nessuno dei due riceve un nuovo ping dal `ping` del sistema operativo, che ne indica il motivo. I dispositivi indicati con un nome host o un indirizzo IPv6, e tutti i dispositivi di una sonda senza `fping`, ricevono il ping da `ping`, che costa alla sonda più CPU.

Una sonda che non può inviare ping si connette invece alla porta TCP `80` del dispositivo. Un dispositivo che accetta o rifiuta la connessione è **In servizio**, e uno che lì aveva risposto e ora tace è **Fuori servizio**. Il silenzio di un dispositivo che lì non ha mai risposto non dice nulla, perché nessuno gli ha inviato un ping: con credenziali SNMP decide solo il walk, e senza di esse il dispositivo mantiene lo stato che aveva, i suoi monitor non vengono valutati e dopo 15 minuti vengono avvisati i loro proprietari. Senza ping non si misurano il tempo di andata e ritorno e la perdita di pacchetti. Vedi [Che cosa serve a una sonda per il ping](/docs/probe/custom-probe#che-cosa-serve-a-una-sonda-per-il-ping).

| Risultato | Dispositivo solo ping | Dispositivo con credenziali SNMP |
| --- | --- | --- |
| Stato (Up o Down) | Dal ping | Dal ping o dal walk: basta che uno dei due risponda |
| Tempo di andata e ritorno del ping e perdita di pacchetti | Registrati come metriche del dispositivo | Registrati come metriche del dispositivo |
| Tempo di risposta SNMP | — | La durata del walk, mai quella del ping |
| Interfacce, vicini, endpoint | — | Da un walk riuscito |
| Identità di sistema, produttore, modello, numero di serie | — | Da un walk riuscito |
| OID di salute e tabelle SNMP | — | Da un walk riuscito |

Le credenziali utilizzabili sono un insieme v1 o v2c con una community string, o un insieme v3 con un nome utente, trovati tramite la [catena delle credenziali](#credenziali-snmp-e-profili-di-credenziali). Un insieme vuoto viene saltato, quindi un dispositivo non viene mai sottoposto a walk con una community predefinita tirata a indovinare.

La perdita di pacchetti riusa la serie del [monitor Ping](/docs/monitor/ping-monitor), quindi si legge allo stesso modo in tutto il prodotto. Il tempo di andata e ritorno ha una serie propria, `oneuptime.monitor.ping.round.trip.time`, perché su un dispositivo di rete il semplice tempo di risposta è quello del walk SNMP. La pagina **Metriche** del dispositivo traccia l'utilizzo delle interfacce e gli OID di salute; il tempo di andata e ritorno dell'ultima ora è disegnato nel pannello del dispositivo sulla mappa.

### I dispositivi per sito nei grafici

Ogni metrica di un dispositivo, anche quelle delle sue porte, dei suoi OID e delle sue tabelle SNMP, porta questi attributi:

| Attributo | Che cosa indica |
| --- | --- |
| `networkDeviceId`, `deviceName` | Il dispositivo |
| `probeId` | La sonda che lo ha interrogato |
| `siteId`, `siteName` | Il [sito](/docs/monitor/network-sites) in cui si trova il dispositivo |
| `siteCode` | Il codice di quel sito, quando ne ha uno |

Così un solo grafico può confrontare i tuoi siti, e un sito che aggiungi più tardi vi compare da solo. Scegli `siteName` sotto **Raggruppa per** nell'[Esploratore metriche](/docs/telemetry/metrics-explorer) o nel grafico di una dashboard, oppure scrivilo in [PromQL](/docs/telemetry/promql):

```text title="PromQL"
# Average round-trip time of each site's devices
avg by (siteName) (oneuptime_monitor_ping_round_trip_time)
```

Un dispositivo che sposti conta nel suo nuovo sito dal polling successivo, e un sito che rinomini prosegue come una nuova linea con il suo nuovo nome. `siteId` resta lo stesso, quindi filtra per quello dove un nome può cambiare. Un dispositivo senza sito non ha nessuno dei tre.

### «SNMP failing» non significa «Down»

Un dispositivo che risponde al ping ma il cui walk fallisce è **In servizio**, contrassegnato da **SNMP failing**, ed entrambe le metà contano:

- È attivo perché qualcosa risponde a quell'indirizzo. Colorarlo di rosso metterebbe nel conteggio degli incidenti un dispositivo che funziona benissimo.
- È SNMP failing perché le sue interfacce, il suo inventario e i suoi OID di salute hanno smesso di aggiornarsi, quasi sempre per le credenziali, un agente SNMP disattivato o un'ACL. Nient'altro nella pagina ti direbbe che i numeri sono congelati.

Un dispositivo il cui ping e il cui walk falliscono entrambi è semplicemente **Fuori servizio**, quindi il contrassegno compare sempre e solo accanto a uno stato verde.

I monitor distinguono i due casi allo stesso modo. **Dispositivo raggiungibile (ICMP)** giudica il solo ping del polling, e un nuovo monitor per dispositivi di rete genera un avviso, non un incidente, e resta online quando SNMP fallisce su un dispositivo che risponde al ping: vedi [I criteri di un nuovo monitor](#i-criteri-di-un-nuovo-monitor).

### Leggere lo stato di un dispositivo

Ogni punto che mostra un dispositivo — l'elenco Dispositivi, la pagina Dispositivi di un sito, la panoramica, la mappa — usa gli stessi tre verdetti e gli stessi qualificatori accanto.

| Verdetto | Significa |
| --- | --- |
| **In servizio** | L'ultimo polling (ping o SNMP), o il monitor associato, ha raggiunto il dispositivo. |
| **Fuori servizio** | L'ultimo polling (ping o SNMP), o il monitor associato, non ha potuto raggiungere il dispositivo. |
| **In sospeso** | Nessun verdetto: mai interrogato, polling disattivato, nessuna sonda assegnata, nessun monitor associato, oppure il monitor associato è disattivato o archiviato. |

| Qualificatore | Compare quando | Cosa fare |
| --- | --- | --- |
| **Non aggiornato** | Nessun polling è stato tentato da ben più dell'intervallo del dispositivo. | Controlla che la sonda del dispositivo sia online e stia al passo con la sua flotta. Finché la sua sonda è in ritardo, i monitor del dispositivo mantengono il loro stato fino all'arrivo del suo polling. |
| **Polling disattivato** | Il polling del dispositivo è disattivato, quindi nulla lo controlla: non ha uno stato, e il suo sito lo esclude. | Riattiva **Polling Enabled**; il dispositivo ha di nuovo uno stato dopo il prossimo polling. |
| **Nessuna sonda** | Il dispositivo è interrogato dalla sonda ma non ne ha una. | Assegna una sonda in grado di raggiungerlo; fino ad allora nulla lo interroga. |
| **Nessun monitor** | Il dispositivo usa l'[override con monitor associato](#loverride-con-monitor-associato) e nulla è associato. | Associa un monitor, o riportalo al polling tramite sonda. |
| **SNMP failing** | Attivo al ping, ma l'ultimo walk SNMP è fallito. | Controlla le credenziali, l'agente SNMP o un'ACL. |
| **Monitoraggio disattivato** | Il monitoraggio del monitor associato è disattivato, quindi il dispositivo mostra **In sospeso** invece dello stato in cui il monitor è rimasto. | Riattiva il monitoraggio del monitor, o associa un altro monitor. |
| **Monitor archiviato** | Il monitor associato è archiviato, quindi il dispositivo mostra **In sospeso** invece dello stato in cui il monitor è rimasto. | Ripristina il monitor dall'archivio, o associa un altro monitor. |

L'elenco **Dispositivi** ha un filtro **SNMP** con tre valori: **OK** (l'ultimo walk è riuscito), **In errore** (l'ultimo walk è fallito) e **Not configured** (solo ping, senza credenziali o mai interrogato). «Quali dispositivi hanno credenziali che hanno smesso di funzionare» è a un clic di distanza. La colonna **Interfacce (attive / non attive)** dell'elenco riporta **Senza SNMP** invece di `0 / 0` per un dispositivo che riceve il ping e non viene mai sottoposto a walk: zero porte funzionanti sarebbe un'affermazione diversa, e sbagliata. Riporta **Non letto** quando **Walk Interfaces** è disattivato, e un trattino quando nessuno interroga il dispositivo.

## Credenziali SNMP e profili di credenziali

Un dispositivo viene sottoposto a walk con il primo insieme di credenziali utilizzabile trovato in questo ordine, e la ricerca si ferma al primo trovato:

```mermaid title="Quali credenziali usa un walk"
flowchart TB
    Own{"Credenziali<br/>digitate sul<br/>dispositivo?"}
    Profile{"Un profilo di<br/>credenziali sul<br/>dispositivo?"}
    Site{"Un profilo<br/>predefinito<br/>sul suo sito?"}
    WalkOwn["Walk con quelle<br/>del dispositivo"]
    WalkProfile["Walk con<br/>quel profilo"]
    WalkSite["Walk con il<br/>profilo del sito"]
    PingOnly["Solo ping"]
    Own --->|"Sì"| WalkOwn
    Own -->|"No"| Profile
    Profile --->|"Sì"| WalkProfile
    Profile -->|"No"| Site
    Site --->|"Sì"| WalkSite
    Site -->|"No"| PingOnly
```

Il passaggio del sito legge il sito del dispositivo e nient'altro: un dispositivo in un'unità non prende un profilo impostato sulla regione sopra di essa. La sonda predefinita di un sito invece scende lungo l'albero, perché una sonda viene copiata una volta sul dispositivo mentre le credenziali vengono rilette a ogni polling; [Siti di rete](/docs/monitor/network-sites#valori-predefiniti-di-monitoraggio) contiene i dettagli.

La **SNMP Port** è del dispositivo, non delle sue credenziali, quindi vale con qualunque di esse venga eseguito il walk. Un dispositivo la cui porta resta a 161 viene sottoposto a walk sulla porta del profilo da cui vengono le sue credenziali, e su 161 senza un profilo. La sua pagina **Impostazioni** dice quale porta è.

### La pagina Credenziali SNMP

**Rete → Impostazioni → Credenziali SNMP** contiene i profili di credenziali del progetto. Un profilo è un insieme con un nome — una community string v1 o v2c, o un utente v3 con il suo livello di sicurezza, i suoi protocolli e le sue chiavi — a cui puntano quanti dispositivi e siti vuoi. Nulla viene copiato sui dispositivi, quindi ruotare una community string è una sola modifica qui, e ogni dispositivo che usa il profilo prende il nuovo valore al polling successivo.

I segreti di un profilo sono cifrati a riposo, e solo i ruoli che possono leggere le credenziali proprie di un dispositivo possono leggerli. Un dispositivo o un sito che mostra il suo profilo ne mostra il nome e la versione, mai i segreti.

Un profilo a cui punta ancora un dispositivo o un sito non può essere eliminato: l'eliminazione viene rifiutata con il conteggio di ciò che la blocca. Sposta quei dispositivi e siti su un altro profilo, o rimuovi il profilo da essi, poi eliminalo.

### Riportare un dispositivo a solo ping

Nella pagina **Impostazioni** del dispositivo, **Modifica impostazioni** ha una casella **Ping only — clear this device's own SNMP credentials** nel suo passaggio **Credenziali SNMP**. Al salvataggio cancella la community string e il nome utente v3 propri del dispositivo. Esiste perché svuotare il campo giusto non è ovvio: un dispositivo v3 resta interrogabile con il walk finché esiste il suo nome utente, qualunque altra cosa tu svuoti.

Cancellare le credenziali proprie del dispositivo non cancella un profilo. Se il dispositivo o il suo sito ne indicano ancora uno, il dispositivo continua a essere sottoposto a walk con quello; rimuovi anche il profilo perché il dispositivo riceva solo il ping.

### In blocco

Seleziona i dispositivi nell'elenco **Dispositivi** e usa:

- **Set SNMP Credential Profile** / **Clear SNMP Credential Profile**: assegna un profilo a una selezione, o toglilo.
- **Switch to Probe Polling**: per i dispositivi con l'override con monitor associato. Scegli una sonda, e da quel momento ogni dispositivo selezionato riceve il ping secondo la sua pianificazione, e il walk quando ha le credenziali. Un monitor già associato resta associato; lo stato del dispositivo ora viene dalla sonda.
- **Create Ping Monitors**: per i dispositivi con l'override con monitor associato, crea un monitor Ping sull'hostname di ogni dispositivo e lo associa, così il dispositivo risulta Up o Down.

La pagina **Dispositivi** mostra un banner quando il progetto contiene dispositivi con l'override con monitor associato senza nulla di associato — dispositivi che nulla interroga e su cui nulla riferisce — e rimanda alla selezione che li sistema.

### Contesti SNMPv3

Un agente può rispondere per più dispositivi a uno stesso indirizzo, ciascuno nel proprio contesto SNMPv3: uno chassis Brocade con Virtual Fabrics risponde per ogni switch logico nel contesto `VF:` seguito dal suo ID di fabric. Aggiungi un dispositivo per switch logico a quell'indirizzo, con SNMP v3, e imposta per ciascuno il **Contesto SNMP v3** nella sua pagina **Impostazioni**; un dispositivo senza contesto viene interrogato nel contesto predefinito dell'agente. Il contesto è del dispositivo, non delle sue credenziali, quindi vale con qualunque profilo di credenziali usi il dispositivo. Lo stesso vale per la sua **SNMP Port**, a meno che non resti a 161.

Una sonda precedente ai contesti SNMPv3 interrogherebbe al suo posto il contesto predefinito, quindi finché non viene aggiornata si limita a fare ping a un dispositivo simile. Anche ogni trap SNMPv3 nomina il suo contesto e scatta solo sul dispositivo interrogato in quel contesto; un trap in un contesto in cui non viene interrogato nessun dispositivo viene registrato come non associato.

## Impostazioni predefinite di monitoraggio del sito

Un [sito di rete](/docs/monitor/network-sites#valori-predefiniti-di-monitoraggio) porta due impostazioni predefinite per i suoi dispositivi. La sua **Sonda predefinita** viene copiata su un dispositivo creato nel sito, o spostato al suo interno, senza una sonda propria. Il suo **Profilo di credenziali SNMP predefinito** viene letto a ogni polling di un dispositivo del sito che non ha credenziali proprie. Imposta entrambi su un sito e un dispositivo può esservi aggiunto con il solo indirizzo, ricevendo ping e walk fin dal primo polling. La guida ai siti spiega fin dove scende ciascuna impostazione predefinita lungo l'albero dei siti.

## L'override con monitor associato

Alcuni apparati nessuna sonda può raggiungerli o interrogarli utilmente con il ping: un dispositivo dietro un NAT, un'appliance la cui salute si giudica meglio con un controllo HTTP, un servizio il cui segnale reale è un controllo di porta. Per questi, **Modifica impostazioni** nella pagina **Impostazioni** del dispositivo ha un **Metodo di monitoraggio**:

| Metodo | Cosa significa |
| --- | --- |
| **Sonda** | Il predefinito. Riceve il ping dalla sonda assegnata secondo la sua pianificazione, e il walk SNMP quando ha le credenziali. |
| **Monitor associato** | Lo stato di un monitor esistente è lo stato di questo dispositivo. |

Passare un dispositivo a **Monitor associato** ne interrompe il polling. La sonda, l'intervallo e l'interruttore del polling lasciano la scheda **Polling & Data Collection**, i vecchi risultati di polling del dispositivo vengono cancellati e il suo stato viene dal monitor che associ. Associarne uno è facoltativo: finché non lo fai, il dispositivo risulta **In sospeso**, contrassegnato da **Nessun monitor**.

Tornare a **Sonda** ripristina il polling e chiede una sonda. Un monitor che era associato resta associato e continua a inviare avvisi; semplicemente non decide più lo stato del dispositivo.

Alla maggior parte dei dispositivi questo non serve. Ogni dispositivo interrogato dalla sonda ha già uno stato di raggiungibilità, quindi non c'è bisogno di associare un monitor Ping per ottenerlo; associa un monitor quando vuoi gli incidenti di quel monitor.

## Polling e raccolta dei dati

Il polling si trova nella pagina **Impostazioni** del dispositivo, nella scheda **Polling & Data Collection** (**Modifica: Interrogazione**). I valori predefiniti vanno bene per un dispositivo nuovo, che non richiede regolazioni:

| Impostazione | Descrizione | Predefinito |
| --- | --- | --- |
| Sonda | La sonda che interroga il dispositivo. | Impostata quando il dispositivo viene aggiunto |
| Polling Enabled | La sonda interroga il dispositivo secondo la pianificazione qui sotto. Disattivalo per sospendere il polling senza eliminare il dispositivo. Finché è disattivato, il dispositivo non ha uno stato e il suo sito lo esclude. | Attivo |
| Polling Interval (Minutes) | Ogni quanto la sonda interroga il dispositivo. Almeno 1 minuto. | 5 |
| Walk Interfaces | Esegue il walk delle tabelle delle interfacce (IF-MIB) a ogni polling: stato, banda, utilizzo ed errori di ogni porta, più i vicini LLDP e CDP per la mappa. Finché è disattivato, il dispositivo non ha conteggi delle interfacce. | Attivo |
| Collect Connected Endpoints | Esegue anche il walk delle tabelle ARP e di inoltro del bridge per trovare ciò che è collegato al dispositivo: terminali POS, stampanti, telefoni, portatili. Da una tabella ARP compila anche l'indirizzo MAC dei dispositivi registrati a quegli indirizzi. Costa walk aggiuntivi a ogni polling. | Disattivo |
| OID Collection Template | Un elenco di OID condiviso e con un nome che il dispositivo raccoglie. Modificare il modello cambia ogni dispositivo collegato al suo polling successivo. | Nessuno |
| Device-Specific Health OIDs | OID aggiuntivi che solo questo dispositivo raccoglie, oltre a quelli del suo modello. | Nessuno |
| Auto-Apply Vendor Health Template | Quando il produttore del dispositivo viene riconosciuto e il suo elenco di OID è vuoto, riempie l'elenco con il modello del produttore al polling successivo. | Disattivo; attivo per i dispositivi importati dal rilevamento |
| Device-Specific SNMP Tables | [Tabelle SNMP](#tabelle-snmp) aggiuntive su cui solo questo dispositivo esegue il walk, oltre a quelle del suo modello. Una tabella con la stessa chiave di una tabella del modello la sostituisce su questo dispositivo. | Nessuna |

Tutto ciò che va da **Walk Interfaces** in giù richiede credenziali SNMP: su un dispositivo solo ping queste impostazioni vengono conservate e non hanno alcun walk a cui applicarsi.

Una sonda interroga fino a `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` dispositivi alla volta, 25 per impostazione predefinita, e ne chiede altri appena ha spazio, così ogni dispositivo viene interrogato al suo intervallo, per quanto grande sia la flotta. La prossima interrogazione di un dispositivo si conta da mezzo minuto prima della precedente, così la sonda lo trova previsto quando chiede quei minuti dopo, in qualunque momento del minuto chieda. Quando sono previsti più dispositivi di quanti la sonda possa interrogarne, il suo **Stato** mostra **In ritardo** e la sua pagina mostra **Interrogazioni dei dispositivi di rete**: [Una sonda è in ritardo](/docs/probe/custom-probe#una-sonda-è-in-ritardo) spiega come farla rimettere in pari. La sonda interroga per primi i dispositivi che attendono da più tempo, e un dispositivo che attende il suo turno non viene dato per offline: i suoi monitor mantengono il loro stato fino all'arrivo del suo polling (vedi [Un dispositivo alla volta](#un-dispositivo-alla-volta)).

### Walk delle interfacce

Con **Walk Interfaces** attivo e credenziali trovate, ogni polling segue per ogni interfaccia lo stato operativo e amministrativo, i bit in entrata e in uscita, l'utilizzo e gli errori. Lo stesso walk raccoglie i vicini LLDP e CDP per la mappa. I vicini, e il modello, il numero di serie e il firmware letti da ENTITY-MIB, cambiano solo quando qualcuno sposta un cavo o sostituisce l'hardware, quindi la sonda li legge al primo polling di un dispositivo, poi una volta all'ora, e di nuovo al primo polling dopo che il dispositivo si è riavviato o risponde con un altro nome di sistema, un'altra descrizione o un altro `sysObjectID`; i polling intermedi conservano ciò che ha letto per ultimo. Un dispositivo con **Collect Connected Endpoints** attivo legge i suoi vicini a ogni polling.

Silenzia un'interfaccia nella pagina **Interfacce** del dispositivo, per una porta di laboratorio o un collegamento scollegato di proposito, e resta nell'inventario ma esce dagli avvisi e dalle metriche. Un walk fallito non cancella mai a metà ciò che è stato raccolto: l'ultima istantanea delle interfacce resta, e il dispositivo viene contrassegnato da **SNMP failing** perché nessuno la scambi per una attuale.

### Modelli di salute dei produttori

Nell'editor **Health OIDs**, **Vendor Health Template** applica un insieme di OID predefinito per il produttore del dispositivo. Molti modelli includono anche [tabelle SNMP](#tabelle-snmp), aggiunte con **Add a Vendor's Tables** nell'editor **Tabelle SNMP**.

| Modello del produttore | OID di salute | Tabelle SNMP |
| --- | --- | --- |
| Generic (Host Resources MIB) | Carico della CPU, RAM totale e disponibile, carico medio | Core della CPU (una riga per core, comunque la piattaforma li numeri) |
| Arista EOS | Carico della CPU, carico medio, RAM totale e disponibile | — |
| Brocade Fabric OS (SAN switches) | Stato dello switch, versione del firmware, CPU, memoria | Stato dello switch, sensori (temperatura, ventole, alimentatori), unità sostituibili (FRU) |
| Cambium Networks cnMatrix | CPU, RAM, flash, temperatura, tensione di alimentazione | Ventole, porte PoE, alimentatore ridondante |
| Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | CPU, memoria libera, client Wi-Fi, connessione a cnMaestro | Radio Wi-Fi (banda, canale, ampiezza, potenza di trasmissione, client, rumore di fondo, airtime, stato), SSID |
| Cisco IOS / IOS-XE | CPU, memoria usata e libera, temperatura, stato delle ventole, stato degli alimentatori | — |
| Cisco MDS 9000 (SAN switches) | CPU, memoria | Alimentatori, moduli, cassetti delle ventole, VSAN |
| Dell Force10 / OS9 | CPU, memoria | — |
| Extreme Networks EXOS / Switch Engine | CPU, temperatura, allarme di sovratemperatura, stato dell'alimentazione | Alimentatori, ventole, memoria per slot, membri dello stack |
| Extreme Networks Fabric Engine / VOSS | Sessione vIST, numero di I-SID | Adiacenze del fabric (IS-IS) chiamate con il nome del vicino, CPU e memoria per slot, sensori di temperatura, ventole, alimentatori |
| Extreme Networks IQ Engine (HiveOS) Access Points | CPU, memoria, client Wi-Fi, temperatura | Radio Wi-Fi (canale, potenza di trasmissione, rumore di fondo), SSID |
| Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Access point, access point attivi, client Wi-Fi | Access point (stato, client, indirizzo, software), radio Wi-Fi (banda, canale, ampiezza, rumore di fondo, airtime occupato), WLAN (SSID, client) |
| Fortinet FortiGate | CPU, memoria, disco | — |
| HPE / Aruba ProCurve | CPU, memoria totale e libera | — |
| HPE Aruba Instant (AOS 8) | Nome del cluster, versione del firmware, conductor | Access point (stato, modello, CPU, memoria), radio Wi-Fi chiamate con il nome dell'access point (canale, potenza di trasmissione, rumore di fondo, utilizzo, client, stato), SSID (client) |
| HPE Aruba Mobility Controller (AOS 8) | Access point, client Wi-Fi, ruolo del controller | Access point (stato, modello, gruppo AP), radio Wi-Fi chiamate con il nome dell'access point (banda, canale, potenza di trasmissione, utilizzo, client, modalità), SSID (client, access point attivi e inattivi), processori, memoria |
| Huawei VRP | CPU, memoria, temperatura | — |
| Juniper Junos | CPU, buffer di memoria, temperatura | — |
| MikroTik RouterOS | Carico della CPU, temperatura, tensione | — |
| Palo Alto PAN-OS | CPU di gestione, utilizzo delle sessioni, sessioni attive | — |
| Sophos Firewall (SFOS / XGS) | Memoria, disco, swap, stato HA e stato del peer, servizio IPsec, temperatura della CPU (SFOS v22 e successivi) | Tunnel IPsec (lo stato richiede SFOS v20 e successivi), core della CPU |
| TP-Link Omada Access Points (EAP) | Client Wi-Fi | — |
| Ubiquiti EdgeOS / EdgeSwitch / UniFi Switches | Carico della CPU, RAM totale e disponibile | — |
| Ubiquiti UniFi Access Points | Stato di isolamento, carico medio, RAM totale e disponibile | Radio Wi-Fi (banda, airtime), SSID (banda, canale, client, potenza di trasmissione, qualità della connessione), core della CPU |

Gli OID del modello vengono copiati nell'elenco proprio del dispositivo, dove puoi sfoltirli o ampliarli. Dopo che il primo walk ha identificato il produttore, la panoramica del dispositivo propone il modello corrispondente finché aggiungerebbe qualcosa, e **Aggiungi i controlli di salute** lo aggiunge con un clic. L'abbinamento legge il `sysObjectID` del dispositivo, e il suo `sysDescr` quando uno stesso numero enterprise ospita due sistemi operativi: Extreme Fabric Engine su hardware universale riporta lo stesso numero enterprise (1916) di EXOS, e solo la sua descrizione (`…-FabricEngine (9.0.4.0)`) li distingue. Gli access point UniFi si distinguono allo stesso modo dai router Ubiquiti (`U6-Pro 6.6.50.15098`), anche quando un firmware più vecchio risponde con il ramo di Net-SNMP, e gli access point IQ Engine dagli switch Aerohive che ne condividono il ramo (`AP230, HiveOS 8.2r1`).

I dispositivi con **Auto-Apply Vendor Health Template** attivo ricevono gli OID e le tabelle del modello al loro primo polling: i dispositivi portati dentro da una regola di importazione automatica, e quelli importati da **Esamina i risultati** con l'interruttore del modello del produttore attivo, come è a meno che tu non lo disattivi. Per dare a molti dispositivi il loro modello in una volta, come una flotta rilevata prima che esistesse l'interruttore, selezionali nell'elenco **Dispositivi** e usa **Applica modello del produttore** (vedi [Modificare molti dispositivi insieme](#modificare-molti-dispositivi-insieme)).

Applicare un modello del produttore è una copia una tantum: nulla si propaga quando il modello cambia. Per più di un singolo dispositivo, usa invece un **OID Collection Template**; i modelli dei produttori vengono proposti come punto di partenza quando ne crei uno.

### Modelli di raccolta OID

Un **OID Collection Template** (**Rete → Impostazioni → Modelli di raccolta OID**) è un elenco di OID con un nome, di solito quello di un tipo di dispositivo come «Cisco Catalyst 9300», a cui si collegano quanti dispositivi vuoi. Il collegamento è vivo, non una copia: l'elenco di OID di un dispositivo viene composto a ogni polling, quindi modificare un modello cambia ciò che ogni dispositivo collegato raccoglie al suo polling successivo, senza alcun passaggio di sincronizzazione.

Prima di crearne uno, verifica che ti serva. I bit in entrata e in uscita per porta, lo stato operativo, l'utilizzo e gli errori al secondo vengono raccolti per ogni porta a ogni polling senza alcun OID (vedi [Walk delle interfacce](#walk-delle-interfacce)), e sono già utilizzabili per gli avvisi porta per porta. I modelli servono per ciò che non è per porta: CPU, memoria, temperatura, ventole, alimentatori, peer BGP.

Se arrivi da Zabbix:

| Zabbix | OneUptime |
| --- | --- |
| Template | OID Collection Template |
| Item | Un OID di quel modello |
| Regola di discovery «Network interfaces by SNMP» con prototipi di item | Integrato e sempre attivo per i contatori delle interfacce: nulla da scrivere |
| Trigger | Criteri del monitor |
| Prototipo di trigger, uno per interfaccia rilevata | Un criterio con **Interfaccia** impostata su `*`, che si estende a ogni porta |
| Regola di discovery su qualsiasi altra tabella SNMP (tunnel, radio, ventole) con prototipi di item | Una [tabella SNMP](#tabelle-snmp) nel modello |
| Prototipo di trigger su una tabella simile | Un criterio SNMP Table Value o SNMP Table Row Is Unhealthy con **Row** impostato su `*` |
| Gruppo di host | Etichette |
| Azione «Link template on host discovery» | L'**OID Collection Template** di una regola di importazione automatica |
| Azione su un gruppo di host («avvisa su ogni switch») | Una [policy di avviso](#policy-di-avviso) |

Un OID in un modello viene raccolto così com'è scritto, quindi un OID che indica una riga di una tabella (`…ifSpeed.3`) raccoglie solo quella riga, qualunque cosa si trovi all'indice 3 il giorno del polling. Tutto ciò che è un elenco — tunnel, radio, ventole, vicini — va in una [tabella SNMP](#tabelle-snmp), che esegue il walk di ogni riga e segue le righe man mano che compaiono e scompaiono. I dati delle interfacce per porta non hanno bisogno né dell'uno né dell'altra: il walk delle interfacce registra come serie lo stato operativo, i bit in entrata e in uscita al secondo, l'utilizzo e un tasso combinato di errori al secondo. Gli errori per direzione, gli scarti, lo stato amministrativo e la velocità del collegamento finiscono nell'inventario delle interfacce del dispositivo, ma non sono serie e non possono generare avvisi.

Ci sono tre modi per collegare i dispositivi, e su una flotta che il rilevamento continua a trovare, il terzo è quello che conta di più:

- Un dispositivo alla volta, nella scheda **Polling & Data Collection** del dispositivo.
- In blocco, selezionando i dispositivi nell'elenco **Dispositivi** e usando **Set OID Collection Template**. La colonna **Modello** dell'elenco mostra quali dispositivi sono collegati a cosa.
- Automaticamente, impostando un OID Collection Template su una regola di importazione automatica, così ogni dispositivo importato da una scansione viene collegato nel momento in cui viene creato.

Un dispositivo raccoglie prima gli OID del suo modello, poi i propri **Device-Specific Health OIDs**. Quando entrambi indicano lo stesso OID, questo viene raccolto una sola volta, prevalgono il nome e la descrizione del dispositivo e le voci del modello mantengono il loro posto, quindi le aggiunte specifiche del dispositivo non possono mai spingerle fuori.

| Limite | Valore |
| --- | --- |
| OID di salute interrogati da un dispositivo | 200 |
| OID in un modello | 150 |
| OID propri di un dispositivo collegato | 50 |
| OID propri di un dispositivo non collegato | 200 |

I limiti si sommano, quindi un dispositivo collegato non può mai interrogare più di 200 OID. Superarli è un errore di convalida al salvataggio, mai un taglio silenzioso al momento del polling, e collegare un dispositivo che ha già più di 50 OID propri viene rifiutato con un messaggio che dice quanti rimuoverne.

Un modello a cui sono ancora collegati dei dispositivi non può essere eliminato. Scollegali prima, per esempio con l'azione di massa **Clear OID Collection Template**, così un'eliminazione non interrompe mai in silenzio la raccolta su un'intera flotta.

### OID personalizzati

Aggiungi gli OID che vuoi raccogliere a ogni polling, in un modello o come aggiunte specifiche del dispositivo:

| Campo | Descrizione | Obbligatorio |
| --- | --- | --- |
| OID | L'OID numerico, come 1.3.6.1.2.1.1.1.0. | Sì |
| Nome | Un nome descrittivo per l'OID, come sysDescr. | No |
| Descrizione | Ciò che l'OID rappresenta. | No |

I valori raccolti sono tracciati nella pagina **Metriche** del dispositivo, e i criteri **Valore dell'OID SNMP**, **OID SNMP presente** e **Tasso dell'OID SNMP (al secondo)** generano avvisi su di essi. Un contatore (Counter32 o Counter64) cresce soltanto, quindi crea l'avviso su quanto in fretta è cresciuto dal polling precedente. Il selettore di OID di questi criteri elenca gli OID che raccoglie il dispositivo scelto, quelli del suo modello e i suoi, quindi non c'è nulla da digitare.

Gli elenchi lunghi di OID vengono suddivisi in più richieste SNMP GET perché ciascuna stia in un solo datagramma UDP. Se tenevi corti i tuoi elenchi di OID perché una versione precedente segnalava come offline un dispositivo che rispondeva `tooBig`, ora non serve più.

### Trovare OID con un walk SNMP

La pagina **Walk SNMP** di un dispositivo, sotto **Altro** nel suo menu, elenca ogni OID a cui il dispositivo risponde, con tipo, valore e, quando OneUptime conosce la MIB, nome. È lo `snmpwalk` che altrimenti eseguiresti dalla rete della sonda, eseguito dalla sonda del dispositivo con le credenziali che OneUptime conserva per esso, che non arrivano mai al tuo browser.

Digita un OID numerico in **OID iniziale** o premi uno dei punti di partenza sotto di esso: **Tutto**, **Sistema**, **Interfacce**, **Risorse dell'host** o **Specifico del produttore**. Poi premi **Avvia walk**. La sonda prende in carico il walk entro dieci secondi e invia una richiesta alla volta, al massimo 1.000 OID in al massimo 45 secondi, così un walk non sommerge mai il dispositivo. Quando c'è altro da leggere, **Continua il walk** legge i 1.000 successivi da dove si è fermato. Un dispositivo ha un solo walk in corso alla volta, e i suoi walk vengono conservati per due giorni.

Ogni riga dice dove il suo OID è noto: un valore che raccoglie un modello di salute di un produttore, una colonna della tabella SNMP di un modello di produttore, un contatore che il walk delle interfacce mostra già nei grafici per ogni porta, o un OID sotto la MIB del suo produttore. Da una riga:

- **Raccogli** aggiunge l'OID ai **Device-Specific Health OIDs** del dispositivo: ogni polling lo raccoglie dal prossimo in poi, e la pagina **Metriche** del dispositivo lo mostra nei grafici. Su un dispositivo collegato a un OID Collection Template, il menu della riga può invece aggiungerlo al modello, per ogni dispositivo che lo usa.
- **Crea un avviso**, che compare quando l'OID viene raccolto, apre un nuovo monitor del dispositivo di rete per il dispositivo con un criterio sull'OID. Un contatore parte da **Tasso dell'OID SNMP (al secondo)** e un indicatore da **Valore dell'OID SNMP**, entrambi sopra una soglia che imposti tu; un uptime avvisa sotto i dieci minuti (il dispositivo si è riavviato), tutto il resto quando cambia rispetto al valore letto.
- **Copia OID**, nel menu della riga, copia l'OID.

**Scarica**, accanto al riepilogo del walk, salva ciò che il walk ha letto in un file: **Testo snmpwalk (.txt)**, un OID per riga come lo stampa `snmpwalk -On`, che ogni strumento SNMP e il supporto di ogni produttore sanno leggere, oppure **Foglio di calcolo CSV (.csv)**, con nome, MIB, tipo e valore di ogni OID. Il file contiene ogni OID letto dal walk, walk continuati compresi, qualunque cosa mostri il filtro, e prende il nome dal dispositivo, dal sottoalbero e dall'ora in cui è stato salvato. Chiunque possa leggere l'ultimo walk del dispositivo può scaricarlo.

Un walk che fallisce dice perché, e cosa controllare: un dispositivo che non risponde (SNMP spento, UDP 161 bloccata o, in v1 e v2c, una community string errata, che un agente ignora senza dire nulla), un utente, una password o un protocollo SNMPv3 che il dispositivo ha rifiutato, o una parte dell'albero che la vista SNMP delle credenziali esclude. Un walk che si ferma a metà conserva ciò che ha letto. Per un walk servono l'autorizzazione **Create Network Device Diagnostic** e una sonda abbastanza recente da fare walk SNMP: con una più vecchia, la pagina ti chiede di aggiornarla.

### Eseguire il walk di molti dispositivi insieme

Quando un valore conta su un'intera flotta, come la CPU di ogni router o la temperatura di ogni switch di un sito, esegui il walk dei dispositivi insieme invece di aprire la pagina di un dispositivo alla volta. Selezionali nell'elenco **Dispositivi**, spuntando le righe o selezionando tutti i dispositivi che corrispondono ai filtri, e usa **Walk SNMP** in **Azioni di massa**. Oppure premi **Confronta con altri dispositivi** nel menu di un OID nella pagina **Walk SNMP** di un dispositivo: la pagina si apre con quel dispositivo scelto e quell'OID come punto di partenza, e tu aggiungi gli altri. La pagina si trova anche in **Rete → Avanzato → Walk SNMP**, dove scegli i dispositivi uno a uno o tutti quelli con un'etichetta.

Il walk di ogni dispositivo viene eseguito come lo esegue la sua pagina: dalla propria sonda, con le credenziali SNMP che OneUptime conserva per esso (v1, v2c o v3, dal dispositivo, dal suo profilo di credenziali o dal suo sito), al massimo 1.000 OID per dispositivo. Si possono sottoporre a walk fino a 50 dispositivi alla volta. Parti da un solo OID per controllare quel valore su ogni dispositivo, o da un sottoalbero per confrontare ciò che i dispositivi espongono sotto di esso. La risposta di ogni dispositivo compare appena arriva, e la pagina attende fino a cinque minuti la sonda più lenta.

I risultati elencano ogni OID a cui ha risposto almeno un dispositivo, un OID per riga:

- **Risposte** dice quanti dei dispositivi il cui walk ha raggiunto l'OID vi rispondono, e si apre sul valore di ogni dispositivo. Un dispositivo il cui walk si è fermato al limite prima dell'OID non viene mai contato come un dispositivo che non lo ha.
- Un valore uguale su tutti i dispositivi viene mostrato una volta sola; i numeri che differiscono sono mostrati come il più basso e il più alto, e il testo che differisce come il numero di valori diversi.
- **Solo gli OID a cui alcuni dispositivi non rispondono**, accanto al filtro, tiene solo gli OID che una parte della flotta non ha.
- **Raccogli su 12 dispositivi** aggiunge l'OID a ogni dispositivo che vi risponde e non lo raccoglie ancora, come fa **Raccogli** su un solo dispositivo: una volta per dispositivo, mai due, e un dispositivo che rifiuta, perché la sua lista è piena per esempio, viene indicato con il motivo mentre gli altri procedono. Quando quei dispositivi sono collegati a un OID Collection Template, il menu della riga può invece aggiungere l'OID al modello, per ogni dispositivo che lo usa.

Sopra i risultati, ogni dispositivo il cui walk non è stato completato è elencato con il motivo e cosa correggere: nessuna sonda, nessuna credenziale SNMP, credenziali rifiutate, nessuna risposta o nessun resoconto dalla sua sonda. Il nome di un dispositivo apre la sua pagina **Walk SNMP** su questo suo walk, dove **Continua il walk** legge oltre e **Crea un avviso** apre un nuovo monitor. **Scarica CSV** salva ogni OID di ogni dispositivo in un solo file, con il nome del dispositivo nella prima colonna. L'indirizzo della pagina conserva i dispositivi e l'OID, così un ricaricamento o un link condiviso apre lo stesso walk, e i walk vengono conservati per due giorni.

### Tabelle SNMP

Parte di ciò che un dispositivo sa è un elenco: una riga per tunnel IPsec, radio Wi-Fi, SSID, vicino del fabric, ventola o alimentatore. Una tabella SNMP è definita dalle sue colonne, e ogni riga viene sottoposta a walk a ogni polling, quindi un tunnel aggiunto, rinominato o eliminato viene seguito senza che nessuno modifichi nulla.

| Campo | Cosa fa |
| --- | --- |
| Nome e chiave | Come si chiama la tabella. La chiave (lettere, cifre e trattini bassi, ricavata dal nome se lasciata vuota) è ciò che usano criteri, metriche e variabili dei modelli, quindi rinominare una tabella non rompe mai un avviso. |
| Tipo | Cosa sono le righe: tunnel VPN, access point Wi-Fi, radio Wi-Fi, SSID Wi-Fi, vicini di routing, hardware o generico. I tipi Wi-Fi alimentano la [pagina Wi-Fi](#la-scheda-wi-fi) del dispositivo. |
| Colonne | Gli OID di colonna da raccogliere (l'OID della voce della tabella più il numero di colonna, come `1.3.6.1.4.1.2604.5.1.6.1.1.1.1.9` per lo stato di un tunnel Sophos), ciascuno con un nome e, facoltativamente, un'unità, un ruolo (stato, banda, canale, ampiezza del canale, potenza di trasmissione, client, rumore di fondo, utilizzo, SSID), etichette dei valori e valori sani. |
| Nomi delle righe | Colonne facoltative i cui valori danno un nome a ogni riga, come il nome della connessione di un tunnel. Senza di esse le righe prendono il nome dal loro indice. Un nome può venire da una tabella sorella che condivide l'indice (Fabric Engine chiama le adiacenze IS-IS a partire da `rcIsisAdjHostName`), o da una tabella madre il cui indice inizia quello di questa tabella (Aruba Instant chiama ogni radio con il nome del suo access point). Una tabella indicizzata per nome (ArubaOS indicizza i suoi SSID per SSID) prende il nome dal suo indice decodificato. |
| Limite di righe | Quante righe conservare: 100 per impostazione predefinita, 250 al massimo. |

I numeri vengono letti come numeri, e il testo che inizia con un numero viene letto come quel numero (`"36"`, `"-95 dBm"`, `"80MHz"`), perché molti produttori mettono i numeri dentro stringhe. Imposta il tipo di valore di una colonna su **Text only** per i valori che sembrano soltanto numerici. Le **Value labels** trasformano i codici in parole (`0=inactive, 1=active`): il valore grezzo resta ciò che viene tracciato e confrontato, l'etichetta è ciò che viene mostrato. Gli **Healthy values** (`1`) dicono quali valori significano che va tutto bene: colorano la riga nella pagina **Tabelle SNMP** del dispositivo e alimentano il criterio **Riga della tabella SNMP non integra**.

Alcune colonne dei modelli dei produttori **regolano** anche il numero che leggono, per le MIB che conservano un valore in un'unità tutta loro: ArubaOS riporta la potenza di trasmissione raddoppiata (letta × 0.5), Aruba Instant il rumore di fondo senza segno (× −1), Aerohive il rumore di fondo più 256 (− 256) e il controller di Extreme l'ampiezza del canale in passi di 20 MHz (× 20). Il numero regolato è ciò che viene mostrato, tracciato e confrontato, quindi **Noise Floor Maggiore di -80** significa la stessa cosa per ogni produttore, e l'editor delle tabelle mostra il calcolo sotto la colonna.

Le tabelle vengono da un [OID Collection Template](#modelli-di-raccolta-oid), condiviso da ogni dispositivo collegato (fino a 10 tabelle), o dal dispositivo stesso in **Device-Specific SNMP Tables** (fino a 10 in più). Si uniscono per chiave a ogni polling, prima il modello, e una tabella del dispositivo con la stessa chiave sostituisce quella del modello. Entrambi gli editor offrono **Add a Vendor's Tables**.

La sonda esegue il walk di ogni colonna come sottoalbero, entro un budget di 30 secondi condiviso da tutte le tabelle del dispositivo. Una tabella su cui non si riesce a eseguire il walk dice perché e non fa mai fallire il polling: la pagina **Tabelle SNMP** del dispositivo conserva le sue ultime righe valide e indica che l'ultimo walk è fallito, mentre i criteri giudicano solo ciò che ha prodotto questo walk, quindi un timeout non viene mai letto come una tabella vuota. Ogni cella numerica viene registrata come metrica `oneuptime.monitor.snmp.table.value`, con gli attributi `snmpTableKey`, `snmpTableName`, `snmpTableColumn`, `snmpTableColumnOid`, `snmpTableRow` e `snmpTableRowIndex`, così una dashboard può tracciare lo stato di ogni tunnel o la potenza di trasmissione di ogni radio, e un monitor di metriche può raggruppare per `snmpTableRow`.

### La scheda Wi-Fi

Un dispositivo il cui walk include una tabella Wi-Fi — access point, radio o SSID, come li portano i modelli Wi-Fi dei produttori — ottiene una pagina **Wi-Fi**. Si apre con gli access point attivi (su un controller), le radio accese, i client e gli SSID, poi elenca ogni access point gestito da un controller con il suo stato, le sue radio e i suoi client; ogni radio con banda, canale, frequenza, ampiezza del canale, potenza di trasmissione, client, rumore di fondo e airtime; e ogni SSID con la sua banda e i suoi client. Le colonne vengono trovate in base al loro ruolo, quindi le tabelle di qualsiasi produttore che contrassegnano le proprie colonne appaiono allo stesso modo.

I produttori suddividono queste informazioni in modi diversi, e la pagina le rimette insieme:

- La frequenza si ricava dalla banda e dal canale con il piano dei canali 802.11 (2.4, 5 e 6 GHz). Un controller che riporta la frequenza dove la sua MIB dice canale (quello di Extreme) viene letto al contrario.
- Una radio che non riporta la banda viene collocata in base al canale: da 1 a 14 è 2.4 GHz, da 32 a 177 è 5 GHz, e un numero usato solo dai 6 GHz (37, 53, 181…) è 6 GHz.
- UniFi riporta canale, potenza di trasmissione e client per SSID: una radio li prende dagli SSID della sua banda.
- Aruba conta i client per radio: i client di un access point sono quelli delle sue radio.
- Un'interfaccia che non trasmette alcuna rete (IQ Engine elenca ogni interfaccia, con N/A per queste) non viene elencata come SSID.
- Una rete che un access point gestisce per sé non è un SSID, quindi non viene né elencata né contata: il collegamento mesh wireless di UniFi (`vwire-…`) e la sua rete per adottare i nuovi dispositivi UniFi (`element-…`), e i servizi WDS e mesh di un controller Extreme. Un SSID nascosto che hai creato tu viene elencato come qualsiasi altro.

Su un dispositivo che non riporta ancora il Wi-Fi, la pagina indica il modello del suo produttore, abbinato dall'ultimo polling come fa l'applicazione automatica, e lo applica con **Applica modello**; le radio compaiono dopo il polling successivo.

### Produttori Wi-Fi supportati

Cosa riporta via SNMP ciascun produttore Wi-Fi, e cosa ha solo il suo cloud:

| Produttore | Access point e controller | Modello del produttore | Letto via SNMP | Richiede l'API cloud del produttore (non sviluppata) |
| --- | --- | --- | --- | --- |
| Cambium Networks | Access point Wi-Fi enterprise (cnPilot, XV, XE, XH) | Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | Banda, canale, ampiezza, potenza di trasmissione, client, rumore di fondo, airtime e stato di ogni radio; SSID; CPU, memoria | Viste della flotta in cnMaestro |
| Ubiquiti UniFi | Access point UniFi (UAP, U6, U7, UK) | Ubiquiti UniFi Access Points | Banda e airtime di ogni radio; canale, client e potenza di trasmissione di ogni SSID; CPU per core, memoria | Dati per client e viste per sito nell'applicazione UniFi Network |
| HPE Aruba | Cluster Instant (AOS 8), tramite il loro controller virtuale | HPE Aruba Instant (AOS 8) | Stato, CPU e memoria di ogni access point; canale, potenza di trasmissione, rumore di fondo, utilizzo, client e stato di ogni radio; SSID con i client | — |
| HPE Aruba | Mobility Controller (AOS 8) | HPE Aruba Mobility Controller (AOS 8) | Stato di ogni access point gestito; banda, canale, potenza di trasmissione, utilizzo e client di ogni radio; SSID con i client; CPU e memoria del controller | — |
| HPE Aruba | Access point con AOS 10, gestiti da Aruba Central | — | Raggiungibilità (ping) | Radio, SSID e client: l'API di Aruba Central |
| Extreme Networks | Access point IQ Engine (HiveOS) | Extreme Networks IQ Engine (HiveOS) Access Points | Canale, potenza di trasmissione e rumore di fondo di ogni radio; SSID; CPU, memoria, client, temperatura | Viste dei client e della flotta in ExtremeCloud IQ |
| Extreme Networks | ExtremeCloud IQ Controller (in precedenza Extreme Campus Controller) e controller ExtremeWireless | Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Stato e client di ogni access point; banda, canale, ampiezza, rumore di fondo e airtime occupato di ogni radio; WLAN con i client | — |
| TP-Link | Access point Omada (EAP) | TP-Link Omada Access Points (EAP) | Il numero di client, su firmware con la MIB dei client EAP di TP-Link | Radio, canali e SSID: l'API di Omada Controller |
| Juniper | Access point Mist | — | Raggiungibilità (ping); access point che si attivano e disattivano, tramite i webhook di Mist | Tutto il resto: l'API cloud di Mist |

I modelli vengono abbinati in base al `sysObjectID` e al `sysDescr` di ogni dispositivo, quindi l'applicazione automatica, **In base al produttore di ogni dispositivo** dell'azione di massa **Applica modello del produttore** e la pagina Wi-Fi li scelgono senza che tu debba dirlo, tranne quello di TP-Link, che applichi tu. Per attivare SNMP, per produttore:

- **Cambium**: in cnMaestro, SNMP si imposta per gruppo di AP (Configuration → Wi-Fi Profiles → AP Groups → Management → SNMP), con una community v2c o un utente v3. Aggiungi ogni access point.
- **Ubiquiti UniFi**: attiva SNMP nell'applicazione UniFi Network, che lo imposta sui dispositivi che gestisce. Aggiungi ogni access point.
- **HPE Aruba Instant**: attiva SNMP per il cluster e aggiungi l'indirizzo del suo controller virtuale come un unico dispositivo; risponde per ogni access point.
- **HPE Aruba Mobility Controller**: aggiungi il controller; gli access point campus non rispondono da soli a SNMP.
- **Extreme IQ Engine**: attiva SNMP nella policy di rete che ExtremeCloud IQ invia agli access point, e aggiungi ogni access point.
- **Extreme Wireless Controller**: attiva SNMP nelle impostazioni di amministrazione del controller e aggiungi il controller.
- **TP-Link Omada**: attiva SNMP per il sito in Omada Controller (Network Config → SNMP), aggiungi gli access point e applica il modello dalla loro pagina Impostazioni o con **Applica modello del produttore**.
- **Juniper Mist**: gli access point Mist non rispondono a SNMP. Aggiungili come dispositivi solo ping per la raggiungibilità, e invia il webhook `device-updowns` di Mist a un [monitor delle richieste in arrivo](/docs/monitor/incoming-request-monitor) per trasformare in incidente un access point che va offline.

La tabella di un controller conserva fino a 250 righe: su un controller con più di 250 access point o radio, il resto non viene elencato, e la tabella lo segnala. I suoi conteggi di access point e di client sono OID di salute, quindi contano tutto.

### Transceiver

Le ottiche SFP, SFP+, SFP28 e QSFP nelle porte di un dispositivo vengono lette a ogni polling che esegue il walk delle interfacce: non c'è nulla da attivare e nessun modello da applicare. Per ogni ottica OneUptime conserva:

- Che cos'è: produttore, codice prodotto, numero di serie, revisione, tipo e lunghezza d'onda, come li riporta l'ottica. Le ottiche di terze parti (FS.com, FLEXOPTIX, Carritech e le altre) si leggono come quelle del produttore dello switch.
- Le sue letture: temperatura, tensione di alimentazione, corrente di polarizzazione del laser e potenza trasmessa e ricevuta, dal suo monitoraggio ottico digitale (DOM, chiamato anche DDM). Un QSFP riporta potenza e polarizzazione per corsia.
- Le soglie del dispositivo stesso: i limiti bassi e alti di avviso e di allarme che lo switch riporta per ogni lettura. Un'ottica viene giudicata in base a questi e a nient'altro; OneUptime non inventa mai limiti propri.
- Un mese di potenza ricevuta: la media giornaliera della corsia più debole negli ultimi 30 giorni. Un connettore sporco, una fibra piegata o un'ottica che si consuma si vedono qui settimane prima che il collegamento cada.

La pagina **Interfacce** del dispositivo si apre con una scheda **Transceiver**: prima i problemi, poi una riga per ottica con la sua porta, che cos'è, uno stato a parole e le sue letture. Una lettura oltre una soglia viene colorata e nominata (**Allarme basso**, **Avviso alto**), e un piccolo grafico della potenza ricevuta del mese sta accanto al valore RX; la riga di un QSFP mostra la sua corsia peggiore. Fai clic su una riga per vedere ogni corsia rispetto a ogni soglia, l'andamento della potenza ricevuta con il suo giorno migliore e l'identità dell'ottica. Un dispositivo che non riporta alcuna ottica, con solo porte in rame o un agente che non le espone, non mostra la scheda.

| Stato | Significa |
| --- | --- |
| Sano | Ogni lettura per cui il dispositivo ha soglie è entro di esse. |
| Avviso | Una lettura è pari o oltre una soglia di avviso. |
| Allarme | Una lettura è pari o oltre una soglia di allarme, o il dispositivo segnala una perdita di segnale o un guasto del trasmettitore. |
| Non rilevato | La porta aveva un'ottica e non ne riporta più, mentre la porta è ancora abilitata. La pagina continua a indicare cosa c'era. |
| Nessuna soglia | L'ottica riporta letture, ma il dispositivo non riporta limiti con cui giudicarle. Genera avvisi su di esse con **Misura del transceiver SNMP**. |
| Rilevato | L'ottica non riporta alcuna diagnostica: è normale per gli SFP in rame e i cavi direct-attach. |
| Porta disabilitata | La porta è spenta, quindi il suo laser è spento per scelta: le sue letture vengono mostrate ma mai giudicate. |

Il `sysObjectID` del dispositivo sceglie da dove vengono le letture: prima la tabella del produttore, dove contiene ciò che quella standard non ha, ed ENTITY-SENSOR-MIB come ripiego.

| Dispositivi | Letto da | Soglie |
| --- | --- | --- |
| Cisco | CISCO-ENTITY-SENSOR-MIB, abbinata alle porte tramite ENTITY-MIB | Sì |
| Arista | ENTITY-SENSOR-MIB, con le soglie di ARISTA-ENTITY-SENSOR-MIB | Sì |
| Juniper | JUNIPER-DOM-MIB, con letture per corsia per le ottiche multi-corsia | Sì |
| HPE Comware e H3C | HH3C-TRANSCEIVER-INFO-MIB | Sì |
| HPE Aruba ProCurve / ArubaOS-Switch | HP-ICF-TRANSCEIVER-MIB | Sì |
| MikroTik RouterOS | MIKROTIK-MIB (`mtxrOpticalTable`), con indicatori di perdita di segnale e guasto del trasmettitore | No |
| Cambium Networks cnMatrix (4.5 e successivi) | CAMBIUM-NETWORKS-TRANSCEIVER-MIB | No |
| Brocade Fabric OS | FA-EXT-MIB (`swSfpStatTable`), letto come testo: `-inf` significa nessuna luce | No |
| Ogni altro dispositivo | ENTITY-SENSOR-MIB (RFC 3433), abbinata alle porte tramite ENTITY-MIB | No |

Il primo polling legge tutto. I polling successivi leggono solo ciò che cambia — le letture, e i numeri di serie che distinguono un'ottica sostituita — e il resto (soglie, identità, quale ottica sta in quale porta) viene riletto quando un'ottica viene inserita, rimossa o sostituita, e almeno una volta all'ora. Un dispositivo senza nessuna di queste MIB costa una richiesta per ogni MIB provata. La lettura ha un proprio budget di 20 secondi, e una lettura che va in timeout o viene interrotta conserva le ultime ottiche valide del dispositivo invece di darle per scomparse.

Un'ottica che manca da una porta abilitata compare subito come **Non rilevato** nella pagina, e conta come mancante ai fini degli avvisi dopo due polling consecutivi, quindi un agente che una volta risponde vuoto non sveglia nessuno. Un'ottica estratta da una porta spenta viene semplicemente dimenticata, e un'interfaccia silenziata mantiene la sua ottica nella pagina ma non genera mai avvisi.

Ogni lettura è anche una metrica del dispositivo, una serie per porta e corsia, nelle unità che mostra la pagina: `oneuptime.monitor.snmp.transceiver.temperature` (°C), `oneuptime.monitor.snmp.transceiver.voltage` (V), `oneuptime.monitor.snmp.transceiver.bias.current` (mA), `oneuptime.monitor.snmp.transceiver.tx.power` e `oneuptime.monitor.snmp.transceiver.rx.power` (dBm), con gli attributi `interfaceName`, `interfaceIndex` e `lane`. Una dashboard può tracciare la luce di un collegamento nell'arco di mesi, e un monitor di metriche può generare avvisi su di essa.

Un'indagine di OneUptime AI su un incidente o un avviso di un monitor del dispositivo di rete parte dalle ottiche delle porte interessate: se sono ancora rilevate o no, ogni lettura rispetto alle soglie del dispositivo e la potenza ricevuta delle ultime settimane. L'IA può anche leggere le ottiche di qualsiasi dispositivo quando gliele chiedi.

### Identità del dispositivo

Dopo il primo walk riuscito, OneUptime legge il gruppo di sistema SNMPv2 e, dove il dispositivo lo supporta, ENTITY-MIB, e compila la scheda del dispositivo: nome di sistema, descrizione, posizione, contatto, tempo di attività, produttore, modello, numero di serie e versione del firmware. Sui dispositivi FortiGate, Juniper, MikroTik e Sophos, una richiesta in più legge dalla MIB propria del produttore ciò che ENTITY-MIB lascia vuoto. L'OID enterprise del produttore (`sysObjectID`) è l'impronta del dispositivo: indica il produttore e sceglie il modello del produttore corrispondente. Le stesse informazioni compaiono nell'[inventario](/docs/inventory/cmdb-sync#attributi-di-asset-dei-dispositivi-di-rete) insieme a tutti gli altri asset.

Un dispositivo solo ping mantiene il nome e l'indirizzo che gli hai dato tu, o una scansione di rilevamento. Ciò che il suo polling non ha letto, lo prende dal rilevamento:

- Il nome di sistema, la descrizione, il `sysObjectID`, la posizione, il contatto, il modello, il numero di serie, il firmware e la versione del software che l'ultima [scansione di rilevamento](#rilevare-i-dispositivi-con-una-scansione-di-rete) del suo indirizzo ha letto via SNMP, e i nomi DNS inverso e NetBIOS che ha trovato.
- Il suo indirizzo MAC, dalla tabella ARP di un router percorso del suo sito o, altrimenti, dalla prima porta Ethernet letta da quella scansione.
- Per un dispositivo interrogato tramite un nome DNS, l'indirizzo in cui la sua sonda ha risolto quel nome.

Questi valori sono tenuti accanto ai campi del dispositivo, mai scritti al loro interno, e ogni scansione, walk di un router o polling che ne rilegge uno lo aggiorna. Una scansione legge l'indirizzo MAC, il modello, il numero di serie, il firmware e la versione del software di un host con qualche richiesta in più dopo il suo gruppo di sistema, per al massimo cinque secondi per host. Un host che smette di rispondere a queste richieste conta comunque come un host che ha risposto, e ciò che la scansione non è riuscita a leggere conserva il suo ultimo valore. La panoramica del dispositivo e il suo elemento nell'inventario indicano quale scansione, router o sonda ha letto ogni valore, e quando. Un valore che hai salvato sul dispositivo non viene mai sostituito. Quando una scansione trova un'altra macchina all'indirizzo del dispositivo, per esempio un lease DHCP che si è spostato, la panoramica lo dice, e non si usa nulla di ciò che quella scansione vi ha letto. La colonna **Vendor / Model** dell'elenco **Dispositivi** mostra il produttore che indicano i valori del dispositivo, e il filtro **Fornitore** dell'elenco e l'ordinamento della colonna trovano ogni dispositivo in base al produttore che la colonna mostra, che sia stato salvato sul dispositivo, letto dal suo polling o da una scansione, o indicato dal suo controller di rete o dall'elenco dei dispositivi rilevati.

Uno switch, un access point o un'appliance Meraki non fornisce via SNMP né numero di serie né firmware: interrogato direttamente, il dispositivo risponde al gruppo di sistema e alle tabelle delle interfacce, che danno il suo modello e il suo indirizzo MAC, e nient'altro. Quando una [connessione Meraki](/docs/monitor/network-traffic#cisco-meraki-senza-netflow) legge la sua organizzazione, il dispositivo prende questi valori, e tutto ciò che il suo polling lascia vuoto, dalla dashboard di Meraki, e la sua scheda **Inventario** nomina la connessione in una riga **Meraki**.

Per rileggere subito un dispositivo, premi **Aggiorna** nella sua scheda **Inventario**. La sua sonda lo interroga entro un minuto e la sua connessione Meraki rilegge l'organizzazione. La scheda dice quando è arrivata la nuova lettura, o che la sonda non è riuscita a raggiungere il dispositivo. **Aggiorna** c'è per chi può modificare i dispositivi di rete, su un dispositivo che una sonda interroga o che una connessione Meraki descrive. Quando arriva la nuova lettura, anche lo stato del dispositivo e la sua scheda **Dettagli del dispositivo** la mostrano. Se tre minuti dopo solo la dashboard di Meraki non è ancora stata letta, la scheda lo dice, con un link alla connessione Meraki nella pagina **Traffico** della rete, la cui riga dice perché.

## Rilevare i dispositivi con una scansione di rete

Invece di aggiungere i dispositivi uno alla volta, scansiona un intervallo di indirizzi da una sonda e importa ciò che risponde.

```mermaid title="Da una scansione a dispositivi interrogati"
flowchart TB
    Scan["Scansione di rilevamento<br/>su una sonda"]
    Ping["Ping di ogni indirizzo<br/>dell'intervallo"]
    Check{"Metodo di scansione?"}
    Read["Leggere via SNMP nome<br/>e produttore di ogni host"]
    Found["Host trovati"]
    Review["Review Results:<br/>scegliere e importare"]
    Rules["Regole di importazione<br/>automatica: importano da sole"]
    Devices["Dispositivi, interrogati<br/>dalla sonda della scansione"]
    Scan --> Ping
    Ping --> Check
    Check -->|"SNMP"| Read
    Check -->|"ICMP"| Found
    Read --> Found
    Found --> Review
    Found --> Rules
    Review --> Devices
    Rules --> Devices
```

:::steps
### Aprire Rilevamento
Vai su **Rete → Rilevamento** e fai clic su **Avvia scansione**. **Discover Devices** nella **Panoramica** di Rete apre lo stesso modulo.

### Dire cosa scansionare
Digita l'intervallo in **Destinazione della scansione**, controlla la **Sonda** e scegli il **Metodo di scansione**: **ICMP (ping)**, con cui parte una nuova scansione, oppure **SNMP**.

### Aggiungere le credenziali da provare
Solo una scansione SNMP chiede le credenziali: scegliendo **SNMP** si aggiunge il passaggio **Credenziali SNMP**, con gli insiemi di credenziali da provare. Una [scansione ICMP](#scansioni-icmp) non ha un secondo passaggio, e **Avvia scansione** si trova nella prima pagina.

### Avviare la scansione
Fai clic su **Avvia scansione**. La sonda scansiona l'intervallo e riporta quanti host ha scansionato e quanti hanno risposto: quanti hanno risposto a SNMP o, in una scansione ICMP, quanti hanno risposto al ping. Per scansionare di nuovo l'intervallo più tardi, fai clic su **Esegui di nuovo** sulla scansione.

### Importare ciò che ha trovato
Fai clic su **Esamina i risultati** sulla scansione, scegli gli host da importare e fai clic su **Avanti**. Scegli ogni quanto vengono controllati e se ognuno riceve un monitor, poi importali; vedi [Importare ciò che una scansione ha trovato](#importare-ciò-che-una-scansione-ha-trovato).
:::

| Campo | Descrizione | Obbligatorio |
| --- | --- | --- |
| Destinazione della scansione | Gli indirizzi da scansionare, in [notazione CIDR o a intervalli di ottetti](#notazione-della-destinazione-della-scansione). | Sì |
| Sonda | La sonda che esegue la scansione. Deve raggiungere l'intervallo direttamente. Su OneUptime Cloud deve essere una sonda propria: le sonde di OneUptime su Internet non eseguono scansioni. Un progetto con esattamente una sonda personalizzata parte da quella. Un progetto senza una sonda propria lo vede indicato, con **Aggiungi una sonda** accanto al campo. | Sì |
| Metodo di scansione | **ICMP (ping)** invia il ping a ogni indirizzo dell'intervallo ed elenca ciò che risponde, senza credenziali: una [scansione ICMP](#scansioni-icmp). **SNMP** invia anch'esso il ping, poi chiede a ogni host che risponde il nome e il produttore. Una nuova scansione parte da **ICMP (ping)**; **Modifica** lo cambia in seguito, e la scansione viene rieseguita. | Sì |
| Credenziali da provare | Il secondo passaggio di una scansione SNMP: gli insiemi di credenziali da provare, in ordine. A ogni host si chiede con ciascun insieme finché uno risponde, quindi aggiungi un insieme per ogni gruppo di dispositivi che condividono versione e community o utente v3. **Aggiungi altre credenziali** ne aggiunge uno. | Quando il metodo è SNMP |

Chiusi sotto **Altri campi** nel primo passaggio, per le scansioni che ne hanno bisogno:

| Campo | Descrizione | Predefinito |
| --- | --- | --- |
| Nome | A cosa serve la scansione, per distinguerla dalle altre. L'elenco mostra la destinazione della scansione quando è vuoto. | Vuoto |
| Cerca i nomi Windows (NetBIOS) | Chiede a ogni host senza nome di sistema SNMP il suo nome NetBIOS, il nome del computer Windows, su UDP 137. Quel nome prevale sul nome DNS inverso dell'host. Solo indirizzi privati e sonde personalizzate; vedi [Come vengono chiamati i dispositivi rilevati](#come-vengono-chiamati-i-dispositivi-rilevati). | Attivo |
| Dai ai dispositivi il nome breve dell'host | Dà ai dispositivi importati il nome della prima parte di un hostname completo: `core-sw-01` invece di `core-sw-01.corp.example.com`. | Disattivo |
| Ripeti questa scansione | Esegue di nuovo la scansione a intervalli, il **Intervallo di nuova scansione (minuti)**, di almeno 15 minuti, per mantenere attivo il rilevamento; vedi [le regole di importazione automatica](#importare-automaticamente-con-le-regole-di-importazione-automatica). Gli host trovati da una scansione ripetuta attendono la tua revisione a meno che una regola di importazione automatica non li abbini. Se è disattivato, la scansione mostra **Su richiesta** e viene eseguita di nuovo ogni volta che fai clic su **Esegui di nuovo**. | Disattivo |

### Notazione della destinazione della scansione

La destinazione della scansione accetta due notazioni, entrambe solo IPv4. CIDR è una sottorete contigua:

```text
192.168.1.0/24
10.0.5.0/28
```

Gli indirizzi di rete e di broadcast vengono saltati, quindi un `/24` scansiona 254 host. `/31` e `/32` non hanno indirizzi di rete o di broadcast da saltare, quindi vengono scansionati tutti i loro indirizzi.

In un intervallo di ottetti, uno qualsiasi dei quattro ottetti può essere un intervallo inclusivo `low-high` invece di un solo numero:

```text
10.16-22.0-255.51-66
10.48-50.0-255.51-66
192.168.1.10-40
10.0.0.5
```

Ogni indirizzo del risultato viene scansionato, e nessuno viene trattato come indirizzo di rete o di broadcast, perché non c'è una lunghezza del prefisso da cui ricavarlo: `10.0.0.0-255` include `10.0.0.0` e `10.0.0.255`.

- Ogni ottetto è un numero da 0 a 255, o un intervallo il cui limite inferiore viene prima. `10.22-16.0.1` viene rifiutato come intervallo invertito invece di non scansionare nulla in silenzio.
- Un indirizzo singolo (`10.0.0.5`) scansiona esattamente quell'host.
- Una scansione copre al massimo 32.768 indirizzi. Una destinazione più ampia viene rifiutata al salvataggio della scansione: dividila in più scansioni o restringi gli intervalli.

Le destinazioni vengono controllate al salvataggio della scansione, quindi un errore di battitura compare nel modulo e non minuti dopo come scansione fallita.

Gli intervalli di ottetti esistono per le reti che non hanno la forma di blocchi CIDR. `10.16-22.0-255.51-66` scansiona da `.51` a `.66` in ogni `/24` da `10.16` a `10.22`: 28.672 indirizzi. Scritto in CIDR servirebbero 1.792 scansioni, e il più piccolo blocco CIDR che lo contiene (`10.16.0.0/13`) ha 512k indirizzi, il 95% dei quali non vale la pena sondare.

### Cosa importa una scansione

Ogni host trovato da una scansione viene importato come dispositivo interrogato dalla sonda, con la sonda della scansione assegnata e il polling attivo, quindi ha uno stato fin dal suo primo polling. Ciò che cambia da un host all'altro è ciò che porta con sé:

- Gli host che hanno risposto a SNMP vengono importati con l'indirizzo che ha risposto come hostname, il nome scelto come descritto sotto e le credenziali che hanno risposto, quindi una scansione v3 importa dispositivi pronti per il walk v3 che iniziano subito a raccogliere interfacce e inventario.
- Gli host che hanno risposto al ping ma non a SNMP — ogni host trovato da una [scansione ICMP](#scansioni-icmp), e gli host che una scansione SNMP non ha potuto identificare — vengono importati senza credenziali. La sonda invia loro il ping secondo la loro pianificazione; aggiungi le credenziali in seguito, sul dispositivo o come profilo su di esso o sul suo sito, e la stessa sonda inizia anche a eseguirne il walk.

Un host già registrato come dispositivo è contrassegnato come **Già aggiunto** e non viene mai importato due volte. Un host viene abbinato al dispositivo che la sonda della scansione conosce: uno che interroga, altrimenti l'unico con quell'indirizzo in un sito in cui interroga dispositivi o è la sonda predefinita. Ogni filiale può avere il suo `10.0.0.5`, quindi il dispositivo di un altro sito con lo stesso indirizzo non fa risultare un host **Già aggiunto**. Una sonda che non interroga nulla e non è la sonda predefinita di nessun sito lo abbina all'unico dispositivo del progetto con quell'indirizzo. Quando più di un dispositivo ha quell'indirizzo, la riga dell'host dice quale è e perché, o perché la sonda non riesce a distinguerli, con i link ai dispositivi. Quando la sonda non può sapere quale di due dispositivi con quell'indirizzo ha trovato, l'host mostra **Già aggiunto** e non può essere selezionato: dai al dispositivo giusto il suo monitor dalla sua pagina. Il polling dà a ogni dispositivo importato uno stato; per sapere quando uno va giù, dagli un monitor: scegli **Un monitor per ogni dispositivo** quando importi, oppure lascia che una [policy di avviso](#policy-di-avviso) ne dia uno a ogni dispositivo che copre. Un host registrato che ha già un monitor mostra invece **Già monitorato**, con un link al suo monitor. Uno senza monitor può essere selezionato di nuovo per dargliene uno: l'importazione dà al dispositivo il monitor del modello e non cambia nient'altro.

Quando gli host che importi includono host SNMP, il passo **Monitoraggio** dell'importazione offre **Applica il modello del produttore di ogni host SNMP al primo polling (consigliato)**, attivo per impostazione predefinita: ogni dispositivo SNMP importato riceve il [modello del produttore](#modelli-di-salute-dei-produttori) corrispondente a ciò che riporta il suo primo walk, i suoi OID di salute e le sue tabelle SNMP, proprio come i dispositivi portati dentro da una regola di importazione automatica. Un dispositivo il cui produttore non ha un modello resta com'è. Disattiva l'interruttore per un lotto che deve partire senza.

### Importare ciò che una scansione ha trovato

**Esamina i risultati** apre gli host della scansione, quelli trovati finora se è ancora in corso, in una finestra che li importa in tre passi:

1. Il passo **Scegli i dispositivi** elenca ogni host con il nome che avrà il suo dispositivo, il suo indirizzo e il produttore; tutti gli host non ancora aggiunti partono selezionati, e anche un host già aggiunto senza monitor può essere selezionato, per dargliene uno: allora mostra **Riceve un monitor**. Cerca per nome, nome DNS, indirizzo o produttore, oppure digita una subnet (`10.48.11.0/24`) o un intervallo di ottetti (`10.48.11-12.0-255`) per elencare gli host che contiene. **Risposta** (**SNMP** o **Senza SNMP**) e **Nome** (**Con nome** o **Solo indirizzo**) restringono ancora l'elenco. La casella sopra l'elenco seleziona o deseleziona tutti gli host mostrati, su tutte le pagine, e vengono importati solo gli host selezionati che l'elenco mostra.
2. Il passo **Monitoraggio** chiede, con **Controlla ogni**, ogni quanto la sonda della scansione controlla i dispositivi, che diventa il **Polling Interval (Minutes)** di ogni dispositivo, e chi viene avvisato quando uno va giù. **Solo stato** li importa con uno stato e senza monitor. **Un monitor per ogni dispositivo** dà a ognuno un monitor dal modello che scegli in **Modello di monitor**: il monitor di un modello per dispositivi di rete legge le interrogazioni del dispositivo, quello di un modello Ping, IP, Porta o NTP controlla l'indirizzo del dispositivo stesso tramite la sonda della scansione, secondo la pianificazione del modello, e quello di un modello Sito web, API o Certificato SSL controlla allo stesso modo l'URL del modello, con l'indirizzo di ogni dispositivo come host e lo schema, la porta, il percorso e la stringa di query così come sono scritti. I modelli di altri tipi non possono controllare un dispositivo e non sono elencati; **Gestisci modelli** apre i tuoi modelli in una nuova scheda, e un modello che aggiungi lì compare nell'elenco quando torni. Prima dell'importazione, il passo mostra cosa genera ogni controllo del modello: un incidente, un avviso o solo lo stato del monitor. I controlli di un modello per dispositivi di rete che leggono un walk SNMP sono elencati in **Solo dispositivi SNMP**, perché gli host che hanno risposto solo al ping ricevono il ping, ma non il walk, finché non hanno credenziali SNMP; quando tutti gli host hanno risposto solo al ping, quei controlli si riducono a una riga. Il modello **Network device alert pack (recommended)** viene proposto per primo, e un progetto che non lo ha ancora lo riceve quando importi. Il riepilogo accanto alle scelte dice cosa creerà l'importazione, compresi i dispositivi che il tuo piano non ha più spazio per monitorare, e conta separatamente dai nuovi i dispositivi già aggiunti che ricevono un monitor.
3. Il passo **Importa** conta separatamente dispositivi e monitor, man mano che ognuno viene creato, trovato già presente o fallisce. Alla fine rimanda a ciò che ha creato ed elenca, sotto il motivo, ogni host che non ha importato e ogni dispositivo importato senza il suo monitor. Un nuovo tentativo riprova solo gli host non riusciti e non crea mai nulla due volte. **Interrompi importazione** si ferma dopo l'host in corso di importazione e mantiene ciò che è stato creato.

L'importazione viene eseguita sul server e agisce per conto tuo: ogni dispositivo e ogni monitor viene creato con i tuoi permessi, e ciò che non puoi creare viene elencato con il motivo. Puoi chiudere la finestra in qualsiasi momento: la riga della scansione mostra a che punto è l'importazione, e **Vedi l'avanzamento** la riapre. **Importa altri dispositivi** ricomincia con gli host rimasti. Un'importazione accetta fino a 5.000 host; importa una scansione più grande in più parti, per subnet o in base a ciò a cui gli host hanno risposto. Le importazioni di un progetto vengono eseguite una alla volta: quella richiesta mentre un'altra è in corso la aspetta.

### Eseguire di nuovo una scansione

Una scansione non si esaurisce con la sua prima esecuzione. Per scansionare di nuovo lo stesso intervallo, per esempio dopo aver installato nuovi dispositivi, fai clic su **Esegui di nuovo** nella riga della scansione, sotto il momento della sua ultima esecuzione. La stessa scansione viene eseguita di nuovo con la sua destinazione, la sua sonda, il suo metodo di scansione e le sue credenziali, quindi non viene creata una seconda scansione: la sua riga mostra **In coda**, poi **Scansione in corso**, e i risultati della nuova esecuzione sostituiscono i precedenti man mano che arrivano. I dispositivi che hai già importato restano come sono. Una scansione che non si ripete mostra **Su richiesta** nell'elenco, e viene eseguita ogni volta che fai clic su **Esegui di nuovo**.

**Esegui di nuovo** compare non appena un'esecuzione è terminata, completata o non riuscita: mentre una scansione è in coda o in corso, il suo avanzamento prende il posto del pulsante, e una seconda esecuzione viene rifiutata. Un'esecuzione viene rifiutata anche finché la sonda della scansione non è connessa a OneUptime, così la scansione conserva i suoi ultimi risultati; avvia la sonda o scegli un'altra sonda in **Modifica**. Una scansione che si ripete conserva la sua pianificazione: si ripete con la stessa frequenza di prima, e la sua prossima esecuzione si conta dalla fine di questa. Eseguire una scansione richiede l'autorizzazione a modificare le scansioni di rilevamento; la sua riga indica chi l'ha eseguita per ultimo, e i log di audit registrano ogni esecuzione come sua. Anche una chiave API con questa autorizzazione può eseguire una scansione, con `POST /api/network-device-discovery-scan/<scan ID>/run`.

### Come vengono chiamati i dispositivi rilevati

Un host rilevato prende il primo di questi nomi che possiede:

1. Il suo nome di sistema SNMP (`sysName`), il nome che il dispositivo riporta per sé. Un segnaposto come `localhost`, o un indirizzo IP, non conta.
2. Il suo nome NetBIOS, il nome del computer che un host Windows o Samba riporta per sé, quando la scansione ha **Cerca i nomi Windows (NetBIOS)** attivo. Mantiene le maiuscole e minuscole riportate dall'host: `WB0024KDS03`.
3. Il suo nome DNS inverso, il record PTR che la sonda cerca dopo la scansione.
4. Il suo indirizzo IP.

I nomi propri del dispositivo vengono prima perché sono quelli usati dai suoi responsabili: un host Windows chiamato `WB0024KDS03` mantiene quel nome anche quando la sua zona inversa lo chiama `wb-0024-kds03.wbhq.com`. Anche il nome DNS inverso viene conservato: **Esamina i risultati** lo mostra accanto all'indirizzo, e il dispositivo lo conserva come suo **Nome DNS**. NetBIOS tronca il nome di un computer a 15 caratteri, quindi un nome NetBIOS che è l'inizio di un nome DNS inverso più lungo (`WB-0024-KITCHEN` per `wb-0024-kitchen-display-03.wbhq.com`) cede il passo al nome DNS inverso.

**Esamina i risultati** mostra il nome che riceverà un dispositivo, e riceve lo stesso nome sia che tu lo importi da lì, sia che lo importi una [regola di importazione automatica](#importare-automaticamente-con-le-regole-di-importazione-automatica). L'hostname del dispositivo è sempre il suo indirizzo IP. Finché il nome di un dispositivo è ancora quello datogli dal rilevamento, la sua panoramica mostra da dove viene il nome come **Origine del nome**.

**Dai ai dispositivi il nome breve dell'host** tronca un nome completo alla sua prima etichetta: `core-sw-01.corp.example.com` viene importato come `core-sw-01`. Si applica a un nome DNS inverso e a un `sysName` che è un hostname completo; tutto il resto (`Core Switch`, `ubuntu-22.04`, un indirizzo IP) resta com'è. Cambia solo come si chiamano i dispositivi, quindi non serve una nuova scansione: **Esamina i risultati** e le regole di importazione automatica lo usano la prossima volta che danno un nome a un host, e i dispositivi già importati mantengono i loro nomi.

Un dispositivo importato da un host con un nome DNS inverso conserva il nome completo come suo **Nome DNS**, che la scansione usi i nomi brevi o no. Viene mostrato nella panoramica del dispositivo, la ricerca dell'elenco **Dispositivi** lo trova, e le regole di assegnazione dei siti confrontano con esso i modelli di hostname, così una regola `*.store-0660.corp.example.com` continua a collocare un dispositivo il cui nome ha perso il dominio. Un nome NetBIOS non viene mai salvato come DNS Name: l'host lo riporta su di sé, e non è un record DNS.

> [!WARNING]
> Le regole delle etichette e dei proprietari confrontano il nome del dispositivo. Un modello scritto per i nomi DNS (`*.wbhq.com`) o per i nomi completi (`*.corp.example.com`) non corrisponde a un dispositivo chiamato con il suo nome proprio o con il suo nome breve. Le regole di assegnazione dei siti provano anche il DNS Name, quindi continuano a corrispondere.

Per accorciare i dispositivi che hai già importato, selezionali nell'elenco **Dispositivi** e usa **Shorten Names to Hostname**. La conferma mostra quanti dispositivi verranno rinominati, con degli esempi. Un dispositivo senza DNS Name conserva il suo nome completo come DNS Name, a meno che quel nome non sia anche il suo nome di sistema SNMP o sia abbastanza lungo da essere stato troncato all'importazione. Un dispositivo viene saltato quando un altro dispositivo ha già il suo nome breve, quando due dispositivi selezionati riceverebbero lo stesso nome breve, o quando il suo nome è cambiato dopo che lo hai selezionato. Le regole di assegnazione dei siti vengono rieseguite per ogni dispositivo rinominato; quelle delle etichette e dei proprietari no, quindi usa [Run Now](/docs/configuration/run-rules-now) su una regola che confronta i nomi dei dispositivi. I monitor Ping esistenti mantengono i loro nomi, e le serie di metriche etichettate con il nome del dispositivo iniziano una nuova serie con il nuovo nome.

:::details Nomi NetBIOS: come funziona la ricerca
Gli host Windows e Samba spesso non hanno un agente SNMP, quindi senza questa opzione verrebbero elencati con un nome DNS inverso che i loro responsabili magari non usano, o per indirizzo. Con **Cerca i nomi Windows (NetBIOS)** attivo, dopo la scansione la sonda chiede a ogni host senza nome di sistema SNMP il suo nome NetBIOS, con una query NBSTAT su UDP 137, iniziando dagli host senza nome DNS inverso. L'opzione è attiva per le nuove scansioni e disattiva per quelle create prima che esistesse; attivarla o disattivarla mantiene i risultati della scansione e ha effetto alla successiva esecuzione della scansione. Funziona al meglio delle possibilità:

- Vengono interrogati solo gli host con indirizzi privati (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) e di NAT di livello operatore (`100.64.0.0/10`). Gli indirizzi pubblici mai.
- Le sonde globali non inviano mai le query, qualunque cosa dica la scansione. Esegui la scansione da una [sonda personalizzata](/docs/probe/custom-probe) all'interno della rete, e consenti UDP 137 dalla sonda e le risposte di ritorno.
- Il nome mantiene le maiuscole e minuscole riportate dall'host (`FILESRV01`), e viene usato solo se ha da 1 a 15 caratteri, è un'etichetta di hostname valida e contiene una lettera.
- La ricerca interroga al massimo 2.000 host per scansione e aggiunge fino a circa un minuto alla fine della scansione. Una sonda personalizzata può aumentare il numero di host con `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`. Quando il limite o il tempo la interrompono prima della fine, il messaggio di stato della scansione dice quanti host non sono stati interrogati, e un host che non risponde mantiene come nome il suo nome DNS inverso, o il suo indirizzo.
- Le query NBSTAT verso molti host possono far scattare le regole di rilevamento delle intrusioni. Disattiva l'opzione nelle scansioni delle reti in cui questo conta, o avvisa prima il tuo team di sicurezza.
:::

:::details Quando un host non ha un nome
Un host elencato per indirizzo in **Esamina i risultati** mostra **Nessun nome trovato** e una (i) accanto. Passa il puntatore sulla (i) o metti a fuoco la (i) per vedere cosa ha restituito ogni modo di dargli un nome:

- SNMP: la scansione non ha controllato SNMP, l'host non ha risposto, o ha risposto senza nome di sistema o con uno che non può essere un nome, come `localhost` o un indirizzo IP.
- NetBIOS: l'opzione è disattiva per la scansione, la scansione è stata eseguita su una sonda globale, l'indirizzo non è stato interrogato (un indirizzo pubblico, o è stato raggiunto il limite di host o di tempo), o l'host non ha risposto su UDP 137.
- DNS inverso: il server DNS della sonda non ha un record PTR per l'indirizzo, ne ha restituito uno che non è un hostname valido, non ha risposto in tempo, ha fallito (SERVFAIL), ha rifiutato la query o non era raggiungibile; oppure l'indirizzo non è mai stato cercato, perché la scansione ha esaurito il tempo per le ricerche dei nomi o il server DNS non rispondeva affatto.

La sonda cerca i nomi tramite i propri server DNS, quelli in `/etc/resolv.conf` dove viene eseguita: quelli dell'host per le sonde Docker Compose incluse, il DNS del cluster per una sonda in Kubernetes. Potrebbero non essere i server a cui chiede la tua postazione, quindi quando un host che sai avere un record PTR non ne mostra nessuno, esegui `oneuptime lookup <address>` [nel container o nel pod della sonda](/docs/probe/custom-probe#eseguire-test-dallinterno-della-sonda) per vedere che cosa risponde ciascuno dei suoi server DNS. Una ricerca che va in timeout o fallisce viene ritentata una volta finché dura il tempo della scansione per le ricerche dei nomi, interrogando a turno ogni nameserver configurato (fino a tre), e solo il «nessun record PTR» del primo nameserver è definitivo. Quando le ricerche continuano a fallire, il messaggio di stato della scansione dice per quanti host, e una nuova scansione riprova. I nomi nel file `/etc/hosts` della sonda vengono usati prima di interrogare il DNS.
:::

:::details Nomi migliori trovati in seguito
Una scansione non trova sempre al primo colpo il nome migliore di un host. I risultati parziali che una scansione in corso carica non hanno nomi, perché i nomi DNS inversi e NetBIOS vengono cercati una sola volta, dopo la scansione, quindi un host importato da essi — da una regola di importazione automatica, o da **Esamina i risultati** mentre la scansione è ancora in corso — prende all'inizio il nome del suo indirizzo IP. Una risposta NetBIOS può andare persa, e un host può ottenere un agente SNMP dopo essere stato importato.

Per questo un dispositivo a cui il rilevamento ha dato un nome ricorda da dove viene il suo nome. Quando una scansione completata del suo indirizzo trova un nome migliore — il suo nome di sistema SNMP o il suo nome NetBIOS invece del suo nome DNS inverso, un nome qualsiasi invece del suo indirizzo IP —, il dispositivo viene rinominato con il nome che gli darebbe ora un'importazione, e il suo DNS Name viene compilato se non ne ha uno. Se un altro dispositivo ha già quel nome, il dispositivo prende il nome con il suo indirizzo tra parentesi (`FILESRV01 (10.0.0.5)`), e se anche questo è occupato, mantiene il suo nome. Una scansione modifica solo il dispositivo che la sua sonda conosce a quell'indirizzo, quello per cui un host risulta **Già aggiunto**: il dispositivo di un altro sito con lo stesso indirizzo mantiene il suo nome e i suoi dettagli, e quando la sonda non può dire quale di più dispositivi ha trovato, non ne viene modificato nessuno.

Un nome può solo migliorare: un dispositivo mantiene il suo nome quando cambia il suo record DNS, o quando una scansione successiva non riceve risposta NetBIOS. Un dispositivo con un nome DNS viene rinominato solo da una scansione che trova lo stesso nome DNS al suo indirizzo, quindi quando l'indirizzo ora appartiene a un'altra macchina (un lease DHCP che si è spostato, per esempio) il dispositivo non prende il nome di quella macchina. Un dispositivo che hai rinominato tu — nella sua pagina Impostazioni, tramite l'API o con **Shorten Names to Hostname** — non viene mai rinominato da una scansione, e nemmeno un dispositivo a cui una [regola di denominazione](#dare-un-nome-ai-dispositivi-secondo-la-tua-convenzione-di-denominazione) ha dato un nome. I dispositivi importati prima che il rilevamento registrasse l'origine dei nomi mantengono i loro nomi, tranne uno che una scansione ancora in corso ha importato con il suo indirizzo IP, che viene rinominato quando quella scansione si completa.
:::

### Dare un nome ai dispositivi secondo la tua convenzione di denominazione

Quando i tuoi dispositivi seguono una convenzione di denominazione tutta tua — `UN1216MNUPLR01` è il player del menu del punto vendita 1216 —, mettila per iscritto come **regole di denominazione** in **Rete → Regole → Regole di denominazione**, e il rilevamento dà un nome ai dispositivi in base a essa invece che in base a ciò che trova. Una regola dice a quali dispositivi si applica (un intervallo IP, il nome rilevato, l'indirizzo MAC, il produttore e il sito, con le stesse condizioni di ogni regola di rete) e come si chiamano: un **modello di nome**, un testo con le parti che cambiano da un dispositivo all'altro tra parentesi graffe.

| Segnaposto | Viene sostituito da | Esempio |
| --- | --- | --- |
| `{site.code}` | Il **Codice del sito** del sito a cui appartiene il dispositivo (definiscilo nelle impostazioni del sito) | `1216` |
| `{site}` | Il nome del sito del dispositivo | `Unit 1216` |
| `{discoveredName}` | Il nome trovato dal rilevamento, come descritto sopra | `dmb-5` |
| `{ip}`, `{ip.1}` … `{ip.4}` | L'indirizzo IP, o una delle sue quattro parti | `51` |
| `{mac}` | L'indirizzo MAC, 12 cifre e lettere | `00050BB07FFC` |
| `{vendor}` | Il produttore del dispositivo | `SICOM Systems` |
| `{lookup}` | Il valore che la tabella di ricerca della regola assegna al dispositivo | `MNUPLR01` |
| `{n}`, `{nn}`, `{nnn}` | Il numero più basso che rende il nome univoco: `1`, `01`, `001` | `01` |

Un segnaposto può essere seguito da filtri, uno dopo l'altro: `upper`, `lower`, `first:N`, `last:N`, `digits` e `nospaces`. `{vendor|first:3|upper}` dà `SIC`, e `{site|digits}` dà `1216` per un sito chiamato «Unit 1216». Il modulo della regola offre ogni segnaposto come pulsante e, mentre scrivi, mostra il nome che riceverebbe un dispositivo di esempio.

Alcune convenzioni sono una tabella più che una formula: nella subnet di ogni punto vendita il dispositivo all'indirizzo `.51` è il player del menu `MNUPLR01`, quello al `.151` lo schermo di sinistra `MNUSCR01`. Apri la sezione **Tabella di ricerca** nel passo **Nome** della regola, scegli qual è la sua chiave — l'ultima parte dell'indirizzo IP, l'indirizzo IP, l'indirizzo MAC o il nome rilevato — e digita le righe, incolla due colonne da un foglio di calcolo o importa un file CSV (**Esporta CSV** la salva di nuovo in un file). Poi `UN{site.code}{lookup}` dà un nome ai menu board di tutti i punti vendita con una sola regola.

Le regole vengono provate partendo dall'alto dell'elenco, e le trascini per cambiarne l'ordine. La prima regola abilitata che corrisponde a un dispositivo, e ha ogni valore di cui il suo modello ha bisogno, gli dà un nome. Un dispositivo a cui una regola non può dare un nome — il suo sito non ha un codice, il suo indirizzo non ha una riga nella tabella di ricerca — viene lasciato alla regola successiva. I nomi dei dispositivi sono univoci in un progetto, quindi un modello con un numero prende il numero più basso ancora libero — `UN{site.code}DRTPLR{nn}` conta a partire da `01` in ogni punto vendita — e se un modello senza numero dà un nome che un altro dispositivo ha già, il dispositivo resta con il suo nome rilevato.

Le regole danno un nome a un dispositivo quando viene importato: da **Esamina i risultati**, da **Dispositivi rilevati** con **Aggiungi al monitoraggio**, e dalle regole di importazione automatica. **Esamina i risultati** mostra, sotto ogni host, il nome con cui verrà creato il suo dispositivo — **Si chiamerà** `UN1216DRTPLR02` — o perché una regola non può dargli un nome, e **Aggiungi al monitoraggio** elenca i nomi allo stesso modo. Un dispositivo a cui una regola dà un nome conserva il nome trovato dal rilevamento come suo **Nome rilevato**, e viene creato nel sito che gli danno le regole di assegnazione dei siti, così il suo nome e il suo sito corrispondono sempre. Una scansione successiva non lo rinomina mai, nemmeno quando trova un nome migliore. Un dispositivo che ha ancora il nome datogli dal rilevamento, per esempio uno importato con il suo indirizzo IP mentre la sua scansione era ancora in corso, prende il nome dalle regole quando una scansione completata gli trova un nome migliore.

Per adeguare alla convenzione i dispositivi che hai già, premi **Applica ai dispositivi esistenti** nella pagina Regole di denominazione, oppure seleziona i dispositivi nell'elenco **Dispositivi** e usa **Applica regole di denominazione**. Nulla viene rinominato finché non confermi: l'anteprima elenca ogni dispositivo il cui nome non segue le regole con il nome che riceverebbe, i dispositivi a cui una regola non può ancora dare un nome con il motivo, e conta i dispositivi che le seguono già. I dispositivi a cui ha dato un nome il rilevamento o una regola sono spuntati; quelli il cui nome è stato digitato da qualcuno sono elencati senza spunta, così un nome scelto da una persona viene cambiato solo se spunti il dispositivo. Un dispositivo che porta già un numero del suo modello mantiene quel numero. Applicare le regole richiede il permesso di modificare le regole di denominazione e di modificare ogni dispositivo di rete del progetto.

### Importare automaticamente con le regole di importazione automatica

Rivedere a mano ogni scansione non regge oltre le prime sottoreti. **Rete → Regole → Regole di importazione automatica** è il posto in cui scrivi l'importazione una volta per tutte: una regola dice quali host rilevati rivendicare (un intervallo IP, e modelli facoltativi di nome di sistema, descrizione e `sysObjectID`) e, facoltativamente, quale modello di monitor e quale [OID Collection Template](#modelli-di-raccolta-oid) ricevono i dispositivi che importa. Il monitor di un modello per dispositivi di rete legge le interrogazioni di ogni dispositivo, quello di un modello Ping, IP, Porta o NTP controlla l'indirizzo di ogni dispositivo stesso, e quello di un modello Sito web, API o Certificato SSL controlla l'URL del modello con l'indirizzo di ogni dispositivo come host. Anche un dispositivo che il progetto ha già riceve il monitor del modello, a meno che non ne abbia già uno: un monitor dello stesso modello, o dello stesso tipo che controlla la stessa cosa, creato per lui, legato a lui, associato a lui o che lo sorveglia. Un monitor di un altro tipo, o un monitor per dispositivi di rete di un altro modello o senza modello, non glielo impedisce mai, così un dispositivo non riceve mai due volte lo stesso monitor, né perde mai quello che la regola gli assegna. Un monitor creato dalla regola continua a contare anche dopo che qualcuno lo sposta in un altro modello o lo scollega, quindi la regola non lo ricrea mai. Una regola contrassegnata come esclusione non rivendica nulla e pone il veto sulle altre: è così che stampanti e telefoni vengono esclusi da una regola su una sottorete ampia.

Puntare una regola su un altro modello dello stesso tipo propone di spostarvi prima i monitor dei suoi dispositivi, ed è la scelta consigliata. Le altre modifiche della regola vengono salvate subito, i monitor vengono spostati sul server, ciascuno mantenendo nome, cronologia, etichette, proprietari e incidenti, e la regola usa il nuovo modello quando ognuno di loro è lì, così non dà mai a un dispositivo un secondo monitor. La pagina mostra l'avanzamento dello spostamento, con **Ferma** e **Riprova**. **Salva senza spostare** punta subito la regola sul nuovo modello e lascia i monitor come sono: ogni dispositivo mantiene il suo monitor e riceve accanto quello del nuovo modello.

In una regola, **Controlla ogni** stabilisce ogni quanto la sonda della scansione interroga ogni dispositivo che la regola importa, come **Controlla ogni** quando importi da **Esamina i risultati**; se lasciato vuoto, è ogni 5 minuti. Una regola con **Includi host solo ping** attivo importa anche gli host che hanno risposto solo al ping, tra cui ogni host trovato da una [scansione ICMP](#scansioni-icmp), e dà anche a loro il suo modello di monitor: la sonda invia loro il ping, quindi i controlli del modello sulla raggiungibilità di un dispositivo e sui trap che invia funzionano subito per loro, e i suoi controlli che leggono un walk SNMP non appena il dispositivo ha le credenziali.

Le regole non hanno una pianificazione propria e non ne hanno bisogno. Le regole abilitate vengono eseguite da sole sui risultati di ogni scansione man mano che arrivano, compresi i risultati parziali che una scansione lunga carica mentre è ancora in corso, quindi gli host vengono importati entro un minuto da quando vengono trovati invece che alla fine dell'intervallo. Attiva **Ripeti questa scansione** su una scansione di rilevamento e la coppia diventa un accordo permanente: la scansione ripercorre il suo intervallo con il tuo intervallo di tempo, e ogni nuovo host che trova viene importato senza che nessuno prema nulla.

Salvare una regola la applica anche ai risultati che il progetto ha già: una regola che scrivi o abiliti oggi raggiunge entro circa un minuto gli host rilevati nelle ultime 24 ore, quindi una regola scritta dopo una scansione non resta in attesa che la scansione venga eseguita di nuovo. I risultati più vecchi restano intatti, perché importare un parco rilevato il mese scorso è una decisione, non un effetto collaterale del salvataggio di una regola. Per importare ciò che un intervallo contiene oggi, fai clic su **Esegui di nuovo** sulla sua scansione: i nuovi risultati sono recenti, e le regole li importano entro un minuto dal loro arrivo. Per importare i vecchi risultati così come sono, usa i due pulsanti di una regola, che raggiungono ogni scansione del progetto, per quanto vecchia:

- **Simulazione** valuta ogni scansione completata e riporta cosa la regola importerebbe e monitorerebbe. Non viene scritto nulla, quindi è il modo sicuro per vedere cosa rivendicherebbe una regola prima di abilitarla su un parco in produzione. Una regola disabilitata può essere sottoposta a simulazione; solo un'esecuzione reale richiede che sia abilitata, ed è per questo che una regola creata nella dashboard parte con **Abilitato** disattivo: eseguine la simulazione, poi attivala.
- **Esegui regola** esegue la stessa valutazione e realizza l'importazione.

**Chi può eseguire una regola.** Un'esecuzione raggiunge ogni scansione del progetto, quindi premere **Simulazione** o **Esegui regola** richiede permessi che coprano l'intero progetto: il permesso di modificare la regola, di creare dispositivi di rete e - quando la regola ha un modello di monitor - di creare monitor, ciascuno con ambito su tutte le risorse del progetto. Un permesso limitato a etichette o a dispositivi di proprietà non basta, e un blocco di team con etichette sulla creazione di dispositivi o monitor rifiuta l'esecuzione. **Esegui ora** di una regola di assegnazione dei siti o di etichette dei dispositivi richiede il permesso di modificare la regola e di modificare i dispositivi di rete, con ambito sull'intero progetto allo stesso modo (vedi [Eseguire le regole sulle risorse esistenti](/docs/configuration/run-rules-now#prima-di-iniziare), che indica ogni permesso).

I parchi grandi vengono importati in lotti cadenzati. Creare un dispositivo o un monitor esegue l'intera pipeline — assegnazione del sito, proprietari, etichette e, per i monitor, il piano, lo stato e il lavoro sulle pagine di stato —, quindi un'esecuzione ne crea qualche centinaio di ciascuno alla volta invece di decine di migliaia in un colpo. Una sola pressione di **Esegui regola** guida tutti i lotti di cui il parco ha bisogno e riporta il totale, quindi una scansione di 900 router è una sola pressione. Se un'esecuzione si ferma con lavoro rimasto, il resoconto dice esattamente quanto («Stopped at the run cap with 409 active monitors still to create»), e premere di nuovo il pulsante prosegue: gli host già importati e i monitor già creati vengono saltati, quindi rieseguire non aggiunge mai due volte.

Dispositivi e monitor sono lavori separati con limiti separati: una regola che riceve un modello di monitor dopo che i suoi dispositivi sono stati importati non crea alcun dispositivo, solo monitor, e il suo resoconto lo dice.

### Scansioni ICMP

Con **ICMP (ping)** come **Metodo di scansione**, quello da cui parte una nuova scansione, la scansione è una semplice scansione ICMP: invia il ping a ogni indirizzo dell'intervallo, riporta quelli che hanno risposto e non invia alcun pacchetto SNMP. Il modulo non ha il passaggio Credenziali SNMP, quindi è una sola pagina con **Avvia scansione**, e nella scansione non viene chiesta né salvata alcuna versione, community string o credenziale v3.

Puoi cambiare il metodo in seguito, con **Modifica** sulla scansione. Un metodo cambiato riesegue la scansione: gli host trovati dalla sua ultima esecuzione vengono cancellati, e i dispositivi già importati restano come sono.

Usane una quando:

- Non hai credenziali SNMP per l'intervallo: un laboratorio, la rete di un tenant, una sottorete che hai ereditato. Una scansione ICMP ti dice cosa è vivo lì senza dover prima indovinare una community string.
- Vuoi un inventario più che un controllo di identità: cosa risponde in questo intervallo, non che modello è. È anche la più veloce delle due, perché salta la richiesta SNMP e il suo timeout per host sugli host che rispondono al ping ma non ti parleranno in SNMP.

Due cose da sapere prima di eseguirne una:

- La sonda ha bisogno di un ambiente di esecuzione che consenta l'ICMP. La scansione esegue il ping con `fping`, un solo processo per migliaia di indirizzi, e dà a ogni indirizzo i due echo a un secondo di distanza che gli darebbe `ping`. Quando `fping` manca o fallisce, esegue invece il `ping` del sistema operativo una volta per indirizzo, il che costa alla sonda più CPU. Entrambi hanno bisogno della capability `NET_RAW` o di un `net.ipv4.ping_group_range` che includa l'utente della sonda (`fping` dalla versione 5.2). I deployment di OneUptime hanno l'una o l'altro: `docker-compose.base.yml` aggiunge la capability, il chart Helm imposta l'intervallo, e l'immagine della sonda contiene entrambi i programmi. Un errore qui di solito significa che un `securityContext` Kubernetes irrigidito impedisce alla sonda di fare ping, o che un'immagine di sonda personalizzata ha omesso sia `fping` sia `ping`. Una scansione ICMP non ha allora nient'altro da provare, quindi fallisce con un messaggio che lo dice, invece di riportare un intervallo vuoto. Se il ping smette di funzionare a metà, la scansione conserva gli host già confermati e indica che l'intervallo non è stato controllato del tutto.
- Tutto ciò che trova viene importato come dispositivo interrogato dalla sonda senza credenziali, che riceve il ping dalla sonda della scansione fin dal suo primo polling. Aggiungi le credenziali, sul dispositivo o come profilo su di esso o sul suo sito, quando le hai, e la sonda inizia anche a eseguire il walk del dispositivo.

Una scansione ICMP trova solo gli host che rispondono all'echo ICMP. Gli host che scartano il ping (gli host Windows per impostazione predefinita, e spesso le VLAN di gestione) le restano invisibili anche quando rispondono a SNMP. Una scansione SNMP copre questo caso: quando il suo passaggio di ping non trova alcun apparato che risponda a SNMP, torna indietro e interroga via SNMP anche gli indirizzi silenziosi. Quindi, se ti aspetti dispositivi gestiti in un intervallo e una scansione ICMP torna vuota, cambia il suo **Metodo di scansione** in **SNMP**.

## Avvisi

Il polling ti dà stato, inventario e grafici. Incidenti, avvisi e chiamate di reperibilità richiedono un monitor, e ci sono due modi per averne uno: una policy di avviso che mantiene un monitor su ogni dispositivo di un insieme, o un monitor che crei per un dispositivo.

### Policy di avviso

**Rete → Impostazioni → Policy di avviso** è il posto in cui gli avvisi di una flotta vengono scritti una volta per tutte. Una policy dice quali dispositivi (un ambito di siti, ruoli dei dispositivi ed etichette) e su cosa ricevono avvisi (un modello di monitor del dispositivo di rete), così «ogni switch di magazzino apre un incidente quando diventa irraggiungibile» è una riga invece di duecento monitor.

```mermaid title="Cosa mantiene una policy di avviso"
flowchart TB
    Scope["Ambito: siti, ruoli<br/>ed etichette"]
    Template["Modello di monitor del<br/>dispositivo di rete"]
    Match["Ogni dispositivo interrogato<br/>dalla sonda che rientra nell'ambito"]
    Monitors["Un monitor per dispositivo,<br/>con il suo nome"]
    Alerts["Incidenti e avvisi"]
    Scope --> Match
    Match --> Monitors
    Template --> Monitors
    Monitors -->|"Criterio soddisfatto"| Alerts
```

OneUptime mantiene quindi un monitor del dispositivo di rete per ogni dispositivo corrispondente, creato dal modello, man mano che i dispositivi vengono aggiunti, spostati tra i siti, rietichettati, archiviati e rimossi; il duecentounesimo switch è coperto nel momento in cui viene rilevato. Una modifica su pochi dispositivi viene applicata subito, e un passaggio ogni cinque minuti raccoglie le modifiche più ampie, come lo spostamento di mille dispositivi in un sito.

- **Ambito** è AND tra i tipi e OR all'interno di un tipo: un dispositivo deve corrispondere ai siti e ai ruoli e alle etichette, dove «nel sito A o nel sito B» è soddisfatto da uno dei due. Un tipo vuoto corrisponde a tutto, quindi una policy con tutti i tipi vuoti copre ogni dispositivo del progetto, e la tabella mostra **Tutti i dispositivi** accanto.
- Sono coperti solo i dispositivi interrogati dalla sonda che hanno una sonda. Un dispositivo con l'override con monitor associato ha già un monitor proprio, e un dispositivo archiviato viene lasciato da parte.
- I monitor creati prendono il nome del dispositivo e restano allineati al modello: modifica i criteri del modello e ogni monitor li segue; modifica a mano un monitor creato e la sincronizzazione successiva lo sovrascrive. Disabilitare una policy mette a riposo i suoi monitor senza eliminarli; eliminare una policy elimina i monitor che ha creato.
- Ciò che qualcuno attiva o disattiva a mano resta così. Un monitor creato che qualcuno ha disattivato resta disattivato finché qualcuno non lo riattiva, qualunque cosa cambi nella policy o nel dispositivo: riabilitare una policy disabilitata riattiva solo i monitor che la sua disabilitazione aveva disattivato. Uno che qualcuno attiva mentre la policy è disabilitata continua a funzionare.
- Un monitor creato che qualcuno sposta in un altro modello, o scollega dal modello della policy, da quel momento è di quella persona: la policy lo lascia andare, non lo sostituisce né lo elimina mai, e non dà al suo dispositivo nessun altro monitor. Vedi [Modelli di monitor](/docs/monitor/monitor-templates).
- Puntare una policy su un altro modello vi sposta i suoi monitor invece di sostituirli. Prima di salvare, il modulo dice quanti monitor vengono spostati: ognuno prende i criteri, l'intervallo e l'accordo tra sonde del nuovo modello, mantiene nome, cronologia, etichette, proprietari e incidenti, e resta della policy. Lo spostamento viene eseguito sul server, con l'avanzamento mostrato sulla pagina, e un monitor che qualcuno ha spostato o scollegato nel frattempo resta come quella persona ha scelto.
- Un modello può sostenere una sola policy, e non può essere scelto contemporaneamente da una regola di importazione automatica, perché un monitor creato appartiene a un dispositivo e a un modello. Il modulo rifiuta queste scelte con una frase. Una policy sopravvive al suo modello: mantiene nome e ambito, non crea nulla finché non viene scelto un altro modello, e compare senza modello nella tabella.

> [!IMPORTANT]
> Ogni monitor creato da una policy conta per il tuo piano. Una policy su un parco grande sono molti monitor da un solo salvataggio, quindi la conferma della policy consigliata indica il numero di dispositivi del progetto prima di creare qualsiasi cosa.

La colonna **Covered Devices** della tabella riporta **Non ancora conteggiato** fino alla prima sincronizzazione della policy, e **Ultima sincronizzazione** dice quando è avvenuta, o perché è fallita.

Finché non ci sono policy, la pagina offre **Create the recommended policy**: un modello di monitor **Network device alert pack (recommended)**, che contiene il [pacchetto di avvisi consigliato](#pacchetto-di-avvisi-consigliato), e una policy **Alert on every device** che lo applica all'intero progetto. Il modello viene ritrovato grazie a un marcatore nella sua descrizione, quindi l'azione non crea mai una seconda copia, ed è un modello di monitor che puoi usare anche per i monitor che crei tu. Restringi poi l'ambito della policy se l'intero progetto è troppo.

### Un dispositivo alla volta

Apri la pagina del dispositivo e fai clic su **Crea monitor** nella scheda **Monitors alerting on this device**. Il modulo del monitor si apre con il tipo Dispositivo di rete e il dispositivo già scelti, e con il [pacchetto di avvisi consigliato](#pacchetto-di-avvisi-consigliato) compilato: controllalo, imposta le gravità e le policy di reperibilità e salva.

La maggior parte di switch, router, firewall e stampanti offre anche un'interfaccia web al proprio indirizzo. **Monitora l'interfaccia web**, nella stessa scheda, apre un monitor **Sito web** per essa: `https://` all'indirizzo del dispositivo, con **Consenti certificati autofirmati** attivo, perché l'interfaccia web di un dispositivo ne ha quasi sempre uno, controllato dalla sonda del dispositivo stesso e con il nome del dispositivo. Cambia l'URL se l'interfaccia risponde in `http`, su un'altra porta o sotto un percorso, poi salva. La scheda elenca il monitor finché il suo nome contiene il nome del dispositivo e il suo URL è all'indirizzo del dispositivo; non cambia lo stato del dispositivo.

Per crearne uno invece da **Monitor**:

1. Vai su **Monitor** e fai clic su **Crea monitor**.
2. Seleziona **Dispositivo di rete** come tipo di monitor.
3. Scegli il dispositivo di rete su cui ricevere avvisi. Tutto ciò che riguarda la raccolta dei dati — hostname, credenziali, pianificazione, walk delle interfacce, OID di salute — viene dal dispositivo; il monitor sceglie solo su cosa generare avvisi, tramite i suoi criteri.

Un monitor del dispositivo di rete non ha un intervallo proprio: viene valutato ogni volta che arrivano i risultati di polling del dispositivo, e ogni volta che arriva un trap dal dispositivo.

Quando i polling si fermano, il monitor viene comunque valutato. Quando un dispositivo resta per tre intervalli di polling, e almeno dieci minuti, senza un polling, i suoi monitor vengono valutati una volta, ogni volta che i polling si fermano, come un polling che non è riuscito a raggiungerlo (un controllo viene eseguito ogni cinque minuti): scatta un criterio che corrisponde a **Dispositivo SNMP online** o **Dispositivo raggiungibile (ICMP)** uguale a False, come **Device unreachable**, e l'incidente dice perché non è arrivato alcun polling, per esempio che la sonda è giù o che il dispositivo non ha una sonda. Un dispositivo con il polling disattivato, o che usa l'[override con monitor associato](#loverride-con-monitor-associato), viene lasciato stare. Il polling successivo valuta il monitor come al solito. Una sonda in ritardo non è però un dispositivo giù: interroga per primi i dispositivi che attendono da più tempo e gli altri aspettano il loro turno, quindi, finché la sonda di un dispositivo è connessa e in ritardo, il dispositivo può restare senza polling tanto più a lungo quanto è in ritardo la sonda, più cinque minuti. Con la sonda in ritardo di 20 minuti, un dispositivo interrogato ogni 5 minuti ha 40 minuti. Fino ad allora i suoi monitor mantengono lo stato del loro ultimo polling e non avvisano nessuno, e il polling che raggiunge il dispositivo li valuta, così un dispositivo giù apre il suo incidente in quel momento. Un dispositivo che resta senza polling più a lungo di quanto spieghi il ritardo della sua sonda viene valutato come irraggiungibile, e l'incidente dice che il ritardo non spiega l'attesa. La prima volta che una sonda trattiene i monitor dei suoi dispositivi mentre è in ritardo, i suoi proprietari, o i Proprietari del progetto se non ne ha, vengono avvisati una volta, come quando si disconnette, con quanto è in ritardo e quanti dei suoi dispositivi attendono. Per avvisare qualcuno ogni volta che una sonda resta indietro, usa un monitor dello stato delle sonde. Una sonda disconnessa non è in ritardo: i suoi dispositivi vengono valutati come irraggiungibili dopo tre intervalli di polling, come sopra.

Un monitor che crei per un dispositivo è legato a quel dispositivo: quello che crei dalla scheda, e quello che crei da **Monitor** sull'indirizzo di un dispositivo che le sue sonde conoscono, trovato come gli host di una scansione: un dispositivo che interrogano, altrimenti l'unico con quell'indirizzo in un sito in cui interrogano dispositivi o sono la sonda predefinita. Sonde che non interrogano nulla e non sono la sonda predefinita di nessun sito lo legano solo a un dispositivo senza sito che sia l'unico del progetto con quell'indirizzo, così un monitor non viene mai legato per ipotesi al dispositivo di un altro sito. In ogni altro caso, scegli il dispositivo in **Dispositivo di rete**, nella sezione **Altri campi** del modulo, oppure cambialo in seguito nella scheda **Dettagli** del monitor. **Aggiungi monitor esistente**, nella scheda del dispositivo, lega un monitor che hai creato prima. Un monitor legato è elencato nelle pagine del dispositivo, ciò che genera viene collegato al dispositivo, e un'importazione o una regola di importazione automatica lo conta, così il dispositivo non riceve mai un secondo monitor come questo. **Rimuovi**, sulla riga di un monitor legato, lo slega dopo la tua conferma: non è più elencato sul dispositivo, ciò che genera da quel momento non viene collegato al dispositivo, e le importazioni e le regole di importazione automatica smettono di contarlo. Il monitor in sé continua a controllare, senza modifiche. Un monitor che il dispositivo elenca per un altro motivo, come uno che un'importazione ha creato per lui o il monitor a cui è associato, non ha **Rimuovi**. Quando cambiano le sonde di un monitor, OneUptime ricalcola il suo legame nello stesso modo. Un monitor non legato ad alcun dispositivo viene legato al dispositivo che le sue sonde ora vedono. Un legame creato da OneUptime passa a quel dispositivo, oppure viene tolto quando non ne vedono nessuno o non riescono a distinguerne due. Un legame che hai impostato o tolto resta come l'hai lasciato, e così uno creato prima che OneUptime registrasse chi lo ha impostato. Ogni cambiamento viene annotato nel feed del monitor. Sotto i monitor del dispositivo, la sua scheda elenca i monitor che controllano il suo indirizzo ma non sono legati ad alcun dispositivo. **Aggiungi** lega uno le cui sonde vedono questo dispositivo. Uno le cui sonde non riescono a distinguerlo da un altro dispositivo con quell'indirizzo, oppure non interrogano alcun dispositivo e non sono la sonda predefinita di nessun sito, dice perché e nomina gli altri dispositivi: se controlla questo dispositivo, legalo con **Aggiungi monitor esistente**.

### Incidenti e avvisi di un dispositivo

Un incidente o un avviso può riguardare un dispositivo di rete. Scegli il dispositivo in **Altre risorse interessate** quando dichiari un incidente o crei un avviso, oppure lascia che lo colleghi un monitor: ciò che un monitor genera viene collegato al dispositivo su cui riferisce — il dispositivo che un monitor del dispositivo di rete sorveglia, il dispositivo associato al monitor, il dispositivo per cui un'importazione di discovery ha creato il monitor, e il dispositivo a cui è legato un monitor che hai creato.

Le pagine **Incidenti** e **Avvisi** del dispositivo, sotto **Attività** nel suo menu, elencano ciò che vi è collegato, e il menu e la panoramica del dispositivo contano quelli aperti. **Dichiara incidente** e **Crea avviso** in quelle pagine partono con il dispositivo già scelto.

### Valori predefiniti dei campi personalizzati

Se il tuo progetto definisce campi personalizzati dei monitor — produttore, elemento di configurazione, servizio responsabile, qualunque cosa serva al tuo CMDB —, un modello di monitor può compilarli. Apri il modello da **Monitor → Impostazioni → Modelli** e imposta i suoi **Valori predefiniti dei campi personalizzati**.

Ogni monitor creato da quel modello in seguito porta quei valori: quelli che crei con **Crea Monitor da modello**, e quelli che crea una regola di importazione automatica o una policy di avviso quando una [scansione di rilevamento](#rilevare-i-dispositivi-con-una-scansione-di-rete) porta dentro mille dispositivi in una volta.

- Un campo lasciato vuoto nel modello non è un valore predefinito: ogni monitor continua a compilarlo per conto suo, così un modello può impostare il produttore per un'intera flotta di switch mentre l'elemento di configurazione resta specifico di ogni dispositivo.
- I valori predefiniti si applicano quando viene creato un monitor, non ai monitor che esistono già. **Sincronizza i campi personalizzati con i monitor collegati**, nella stessa scheda, li porta sui monitor esistenti. Sovrascrive i campi che il modello imposta, compresi i valori digitati a mano, e la sua conferma indica prima quei campi; i campi che il modello lascia vuoti non vengono mai toccati.

Un semplice **Sincronizza dal modello** lascia stare i campi personalizzati: inviare i criteri o un intervallo non riscrive mai i valori sui tuoi monitor.

## Criteri di monitoraggio

I criteri controllano ogni risultato di polling e ogni trap, e aprono incidenti o avvisi.

### Tipi di filtro disponibili

| Tipo di filtro | Cosa controlla | Su un polling solo ping |
| --- | --- | --- |
| SNMP Device Is Online | Se il dispositivo è raggiungibile, via ping o SNMP: lo stesso verdetto del suo stato. Nonostante il nome, un dispositivo che risponde al ping è online mentre il suo SNMP fallisce. | Valutato |
| Device Is Reachable (ICMP) | Se il dispositivo ha risposto al ping della sua sonda in questo polling, qualunque cosa abbia fatto SNMP. | Valutato |
| ICMP Response Time (in ms) | Il tempo medio di andata e ritorno del ping del polling. Nessun verdetto su un polling il cui ping non ha ricevuto alcun echo. | Valutato |
| ICMP Packet Loss (in %) | La quota di richieste echo del ping a cui il dispositivo non ha risposto. | Valutato |
| SNMP Walk Is Succeeding | Se l'ultimo walk SNMP è riuscito. Falso è lo stato «SNMP failing»: raggiungibile, ma interfacce e inventario hanno smesso di aggiornarsi. | Non valutato |
| SNMP Response Time (in ms) | Il tempo di risposta del walk in millisecondi, mai quello del ping. | Non valutato |
| SNMP OID Value | Il valore restituito da un OID. | Non valutato |
| SNMP OID Exists | Se un OID restituisce un valore. | Non valutato |
| SNMP OID Rate (per second) | Quanto in fretta un OID contatore è cresciuto, al secondo, dal polling precedente: un contatore cresce soltanto, quindi crea l'avviso su questo e non sul suo valore. Nessun verdetto finché non è stato letto due volte. | Non valutato |
| SNMP Interface Is Down | Vero quando un'interfaccia abilitata a livello amministrativo è inattiva a livello operativo, o quando il dispositivo non elenca più l'interfaccia indicata dal criterio. | Non valutato |
| SNMP Interface Utilization (in %) | L'utilizzo del collegamento dell'interfaccia più carica. | Non valutato |
| SNMP Interface Errors (per second) | Il tasso di errori dell'interfaccia peggiore. | Non valutato |
| SNMP Fibre Channel Counter (per second) | Un contatore Fibre Channel delle porte di uno switch SAN — errori CRC, frame scartati, perdita di credito e gli altri — al secondo, sulla porta peggiore nell'ambito; `*` genera un avviso per porta. | Non valutato |
| SNMP Transceiver Not Detected | Vero quando una porta che aveva un'ottica non ne ha riportata nessuna per due polling consecutivi, mentre la porta è abilitata. | Non valutato |
| SNMP Transceiver Past Alarm Threshold | Vero quando la lettura di un'ottica è pari o oltre una soglia di allarme riportata dal dispositivo, o il dispositivo segnala una perdita di segnale o un guasto del trasmettitore. | Non valutato |
| SNMP Transceiver Past Warning Threshold | Lo stesso con le soglie di avviso; conta anche un'ottica oltre una soglia di allarme. | Non valutato |
| SNMP Transceiver RX Power Drop (in dB) | Di quanto la potenza ricevuta di un'ottica è al di sotto della sua migliore media giornaliera degli ultimi 30 giorni. | Non valutato |
| SNMP Transceiver Reading | Una lettura — potenza RX o TX (dBm), temperatura (°C), tensione di alimentazione (V) o corrente di polarizzazione (mA) — rispetto a un valore tuo, per i dispositivi che non riportano soglie. Soddisfatto quando corrisponde una qualsiasi corsia di una qualsiasi ottica nell'ambito. | Non valutato |
| SNMP Table Value | Una colonna di una [tabella SNMP](#tabelle-snmp), riga per riga. Soddisfatto quando corrisponde una qualsiasi riga nell'ambito; Row `*` genera un avviso per riga. | Non valutato |
| SNMP Table Row Is Unhealthy | Vero quando una riga nell'ambito ha uno stato al di fuori dei valori sani della sua colonna. Row `*` genera un avviso per riga. | Non valutato |
| SNMP Table Row Count | Quante righe ha una tabella, o le righe nell'ambito. | Non valutato |
| SNMP Trap Received (Trap OID) | Soddisfatto quando arriva dal dispositivo un trap con l'OID indicato. | Attivato dai trap |
| SNMP Trap Varbind Value | I valori che porta un trap, o uno dei suoi varbind. | Attivato dai trap |

In un polling senza walk, i criteri indicati come «Non valutato» non restituiscono alcun verdetto invece di uno negativo. Un criterio che apre un incidente quando il tempo di risposta SNMP è troppo alto non può scattare su un dispositivo che riceve solo il ping, quindi un dispositivo solo ping sorvegliato da criteri basati sul walk non genera mai falsi allarmi. Anche un polling che non è riuscito a leggere le interfacce o una tabella del dispositivo, o che non ha avuto risposta via SNMP, non dà alcun verdetto su di esse: un incidente aperto per una di esse resta aperto finché un polling non la legge di nuovo.

I controlli ICMP leggono il ping che ogni polling invia già dalla sonda del dispositivo, accanto al suo walk SNMP, quindi non richiedono un monitor Ping né un aggiornamento della sonda. Possono essere giudicati su un arco di tempo, come i controlli sul tempo di risposta. Un polling da una sonda troppo vecchia per inviare il ping non dà alcun verdetto su di essi.

I controlli sulle interfacce richiedono **Walk Interfaces** attivo nelle impostazioni di polling del dispositivo, come è per impostazione predefinita. I controlli sugli OID leggono gli OID di salute configurati del dispositivo. Le interfacce disabilitate a livello amministrativo sono spente di proposito e non contano mai come guasti.

**Utilizzo dell'interfaccia SNMP (in %)** accetta anche **Anomalmente alto**, **Anomalmente basso** e **Anomalo**, con **Sensibilità** e **Finestra di riferimento** come in un [Monitor metriche](/docs/monitor/metrics-monitor). Ogni interfaccia nell'ambito viene confrontata con il proprio utilizzo alla stessa ora della settimana nei giorni precedenti, così come questo passaggio del monitor l'ha interrogata, quindi un collegamento di backup che lavora al massimo ogni notte viene giudicato sulle proprie notti, non sulle porte tranquille accanto. L'incidente o l'avviso nomina l'interfaccia più lontana dal proprio intervallo, e quante altre sono fuori dal loro. Un'interfaccia sta ancora imparando, e non genera nulla, finché quell'ora della settimana non ha due settimane della sua cronologia.

L'utilizzo interrogato prima che ogni passaggio avesse la propria cronologia non appartiene a nessun passaggio. Un monitor con un solo passaggio lo legge come proprio, quindi non deve imparare di nuovo; un monitor con più passaggi lo lascia fuori, e ogni passaggio impara dai propri polling. La cronologia di un'interfaccia risale fin dove vengono conservate le metriche dei monitor: 30 giorni, salvo che un'installazione self-hosted lo cambi. Se vengono conservate per meno di due settimane, un monitor con un solo passaggio confronta ogni interfaccia con l'intervallo di tutte le sue interfacce insieme, e un monitor con più passaggi continua a imparare.

I criteri delle tabelle SNMP scelgono una tabella, una colonna (per SNMP Table Value) e un ambito di righe. Vuoto giudica tutte le righe come un unico avviso combinato; `*` genera un avviso separato per ogni riga, ognuno dei quali si risolve da solo e porta il nome della sua riga; qualsiasi altro valore indica una riga per nome o per indice. I numeri si confrontano come numeri, e il testo sia con il valore grezzo sia con la sua etichetta, quindi Diverso da `active` e Diverso da `1` intercettano entrambi un tunnel Sophos inattivo. Una tabella il cui walk è fallito in questo polling non viene valutata invece di essere letta come vuota, e i criteri delle tabelle giudicano solo il walk attuale, non un arco di tempo.

I criteri dei transceiver hanno un ambito come i controlli sulle interfacce: vuoto giudica tutte le ottiche come un unico avviso combinato, `*` genera un avviso separato per ogni porta con un'ottica (ognuno si risolve da solo e porta il nome della sua porta), e qualsiasi altro valore indica una porta per nome o per alias. Giudicano i [transceiver](#transceiver) del dispositivo così come sono in questo polling, che contengono già la loro storia — da quanti polling manca un'ottica, un mese di potenza ricevuta —, quindi nemmeno loro vengono valutati su un arco di tempo. Un polling in cui la lettura dei transceiver è fallita li lascia a giudicare l'ultima lettura valida, quindi un avviso aperto non si risolve con un polling che non ha potuto guardare.

### I criteri di un nuovo monitor

Un nuovo monitor per dispositivi di rete parte con tre criteri. Vengono controllati in ordine, e il primo che corrisponde imposta lo stato del monitor:

| Criterio | Corrisponde quando | Stato | Genera |
| --- | --- | --- | --- |
| Offline | Il dispositivo non risponde né al ping né a SNMP: **Dispositivo SNMP online** è Falso. | Offline | Un incidente |
| SNMP non funziona | Il dispositivo risponde al ping, **Dispositivo raggiungibile (ICMP)** è Vero, mentre il suo walk fallisce, **Walk SNMP riuscito** è Falso. | Online | Un avviso, con la gravità di avvertimento del progetto |
| Online | Il dispositivo risponde al ping o a SNMP. | Online | Nulla |

Se SNMP non funziona, il dispositivo non è offline. Una community string cambiata, un agente SNMP fermato o un'ACL bloccano il walk su ogni dispositivo che toccano, mentre ognuno di essi risponde ancora al ping e inoltra il traffico. Un solo problema di credenziali su 3.000 switch significa 3.000 avvisi che dicono che SNMP non funziona, con una sola cosa da sistemare, invece di 3.000 dispositivi fuori servizio sulle tue pagine di stato. L'avviso si risolve al primo polling il cui walk riesce.

Il criterio «SNMP non funziona» imposta lui stesso lo stato su Online, così un dispositivo rimasto offline per un polling e tornato con SNMP che ancora non funziona è Online in quel polling, con l'avviso.

Offline richiede che falliscano entrambi, non solo il ping, perché un apparato dietro un'ACL che scarta l'ICMP proveniente dalla sonda risponde comunque a SNMP, ed è attivo. Se ogni dispositivo che sorvegli risponde al ping, puoi invece fare di **Dispositivo raggiungibile (ICMP)** uguale a Falso il tuo Offline, e aggiungere criteri **Tempo di risposta ICMP (in ms)** o **Perdita di pacchetti ICMP (in %)** per un collegamento lento o con perdite. A un dispositivo che riceve solo il ping non viene mai detto che il suo SNMP non funziona: senza walk, quel criterio non viene valutato.

I monitor creati prima di questa modifica mantengono i criteri che hanno. Per dare a uno di essi i nuovi criteri, aggiungili nel modulo dei criteri del monitor, oppure nel modello da cui vengono creati i monitor, e usa **Sincronizza dal modello**.

### Pacchetto di avvisi consigliato

Fai clic su **Add Recommended Alerts** nel modulo dei criteri per aggiungere un insieme di criteri predefinito: gli avvisi che vuole la maggior parte degli operatori di rete, senza costruirli a mano ogni volta. Il pacchetto viene compilato quando crei un monitor dalla pagina del dispositivo, ed è ciò che contiene il modello della policy di avviso consigliata.

| Criterio | Scatta quando | Crea |
| --- | --- | --- |
| Device unreachable | Il dispositivo smette di rispondere al ping e a SNMP. | Incidente |
| SNMP walk failing | Il dispositivo risponde al ping ma il suo walk SNMP fallisce. Mantiene il monitor online. | Avviso |
| Interface down | Un'interfaccia abilitata a livello amministrativo diventa inattiva a livello operativo. | Incidente |
| Interface saturated | Un'interfaccia lavora oltre l'80% di utilizzo. | Avviso |
| Interface errors | Un'interfaccia registra più di 1 errore al secondo. | Avviso |
| Transceiver not detected | Un'ottica non viene più rilevata in una porta ancora abilitata, per due polling consecutivi. | Avviso |
| Transceiver past its alarm threshold | La lettura di un'ottica è oltre una soglia di allarme riportata dal dispositivo, o il dispositivo segnala una perdita di segnale o un guasto del trasmettitore. | Avviso |
| Transceiver RX power dropping | Un'ottica riceve almeno 2 dB di luce in meno rispetto al suo giorno migliore degli ultimi 30. | Avviso |

Quando il dispositivo esegue il walk di [tabelle SNMP](#tabelle-snmp) che dichiarano valori sani, il pacchetto aggiunge anche un criterio **Riga della tabella SNMP non integra** per ciascuna di queste tabelle, con Row `*`: un incidente per riga per i tunnel, i vicini di routing e gli access point di un controller («IPsec Tunnels: row unhealthy», o «Access Points: row unhealthy» per un access point sparito dal suo controller), e un avviso per riga per le tabelle hardware e le radio.

SNMP walk failing è un avviso e non un incidente di proposito: il dispositivo non è inattivo, quindi svegliare qualcuno alle 2 di notte per questo sarebbe sbagliato, ma il suo inventario ha smesso di aggiornarsi e qualcuno dovrebbe sistemare le credenziali. Non scatta mai su un dispositivo solo ping, perché il criterio non viene valutato quando non c'è stato alcun walk, né su un dispositivo che non risponde a nulla, caso che spetta a **Device unreachable**: controlla anche **Dispositivo raggiungibile (ICMP)**.

Inoltre, quando corrisponde, imposta lo stato del monitor su online. Il suo avviso si risolve al primo polling il cui walk riesce.

Gli altri avvisi del pacchetto non cambiano alcuno stato, e un criterio che non cambia alcuno stato non ne decide nessuno: lo stato viene dai criteri che lo cambiano, Device unreachable, Interface down e gli incidenti delle tabelle, e quando nessuno di essi corrisponde il monitor è sul suo stato predefinito, online. Così un dispositivo che ha perso un polling ed è tornato con una porta sopra l'80%, una porta che registra errori, un'ottica oltre la sua soglia o una ventola guasta è online in quel polling, con l'avviso aperto. Prima restava offline finché uno di quegli avvisi continuava a corrispondere, con il suo incidente risolto e la sua pagina di stato rossa: solo il primo criterio che corrispondeva decideva lo stato. I monitor creati in precedenza dal pacchetto non richiedono modifiche per questo. Perché **SNMP walk failing** resti silenzioso su un dispositivo che non risponde a nulla, aggiungi **Dispositivo raggiungibile (ICMP)** uguale a Vero a quel criterio in un modello o un monitor creato in precedenza dal pacchetto, poi usa **Sincronizza dal modello** sui monitor del modello; i monitor di una policy di avviso seguono da soli il suo modello.

Ogni criterio del pacchetto controlla qualcosa di suo, quindi ciascuno apre il proprio avviso o il proprio incidente, qualunque altra cosa corrisponda nello stesso polling: una porta sopra l'80% e una porta che registra errori nello stesso polling sono **Interface saturated** e **Interface errors**, due avvisi, ciascuno dei quali si risolve quando il suo problema scompare. Un criterio che aggiungi e che controlla la stessa cosa di uno di quelli del pacchetto con un'altra soglia, come un livello critico sopra il 95% per **Interface saturated**, è un suo livello: il dispositivo o la porta riceve un solo avviso, da quello dei due che viene prima nell'elenco.

I tre criteri dei transceiver generano un avviso per porta (`*`), e sono avvisi e non incidenti per lo stesso motivo: un'ottica spenta porta già giù la sua interfaccia, e Interface down chiama la reperibilità per quello, mentre questi dicono perché, o avvertono prima che succeda. 2 dB sono circa un terzo della luce persa: ben oltre i pochi decimi di dB di cui oscilla da un giorno all'altro un collegamento sano, e abbastanza presto per pulire un connettore prima che il collegamento perda il suo margine. Nessuno di essi può scattare su un dispositivo che non riporta ottiche.

Dopo aver aggiunto il pacchetto, scegli come sempre le gravità e le policy di reperibilità per ogni criterio; le soglie sono modificabili come quelle di qualsiasi criterio che costruisci tu.

## Trap SNMP

Il polling rileva un problema al polling successivo; i trap lo rilevano in pochi secondi. Ogni sonda esegue un ricevitore di trap SNMP che accetta trap e inform v1, v2c e v3 e li inoltra a OneUptime. Conferma ogni inform che accetta, così il dispositivo smette di inviarlo di nuovo.

```mermaid title="Da un trap a un incidente"
flowchart TB
    Device["Dispositivo di rete"]
    Probe["Ricevitore di trap<br/>della sonda, UDP 162"]
    Match["OneUptime abbina l'IP<br/>di origine a un dispositivo"]
    Monitors["I monitor del dispositivo<br/>di rete del dispositivo"]
    Incident["Incidente o avviso"]
    Device -->|"Trap"| Probe
    Probe -->|"Inoltrato"| Match
    Match --> Monitors
    Monitors -->|"Criterio soddisfatto"| Incident
```

### Abilitare il ricevitore di trap

Il ricevitore è attivo per impostazione predefinita e ascolta su UDP 162. Configuralo sulla sonda con variabili d'ambiente:

| Variabile d'ambiente | Descrizione | Predefinito |
| --- | --- | --- |
| `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | Impostala su `false` per disattivare il ricevitore di trap. | `true` |
| `PROBE_SNMP_TRAP_RECEIVER_PORT` | La porta UDP su cui ascolta il ricevitore. | `162` |
| `PROBE_SNMP_TRAP_RATE_LIMIT_PER_MINUTE` | Quanti trap inoltra al minuto prima di scartare il resto. | `300` |
| `PROBE_SNMP_ENGINE_ID` | L'ID del motore SNMPv3 della sonda, in esadecimale (da 5 a 32 ottetti). Impostalo solo per mantenere l'ID del motore di un ricevitore che questa sonda sostituisce. | Ricavato dall'ID della sonda |

Il limite vale per tutti i dispositivi insieme. Una volta esaurito, i trap di un dispositivo che ne ha inviato meno di un decimo passano ancora, fino ad altrettanti per tutti questi dispositivi, così un dispositivo rumoroso non mette a tacere gli altri. La sonda scarta il resto e scrive nel log quanti, e quale indirizzo ne ha inviati di più. Non conferma un inform che scarta, quindi il dispositivo lo invia di nuovo.

Con la rete host, che usa ogni configurazione della pagina [Sonde personalizzate](/docs/probe/custom-probe), la sonda riceve i trap all'indirizzo dell'host stesso. Senza, pubblica la porta UDP perché i trap possano raggiungerla:

```bash
docker run ... -p 162:162/udp oneuptime/probe
```

Fuori da Docker, una porta sotto la 1024 richiede privilegi elevati: esegui la sonda con questi privilegi, oppure imposta `PROBE_SNMP_TRAP_RECEIVER_PORT` su una porta sopra la 1024 e invia lì i trap dei tuoi dispositivi. Un bind fallito viene registrato nei log e non influisce mai sul polling. La pagina della sonda indica la porta che non riesce ad aprire, e la sonda riprova ogni 30 secondi.

`probe-1`, la sonda che un OneUptime self-hosted esegue con Docker Compose, usa la rete del server stesso e riceve i trap sulla sua porta 162. Se un altro programma del server occupa quella porta, imposta `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT=1162` in `config.env`, esegui `npm start` e invia i trap dei tuoi dispositivi alla porta 1162. `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED=false` disattiva il suo ricevitore di trap.

Poi punta la destinazione dei trap dei tuoi dispositivi verso la sonda; su Cisco IOS, per esempio:

```text
snmp-server host <probe-ip> traps version 2c <community>
```

### Trap e inform SNMPv3

Un trap SNMPv3 è firmato, e di solito cifrato, con le chiavi di un utente, quindi una sonda lo accetta solo da un utente che conosce: le credenziali SNMPv3 dei dispositivi assegnati a essa e il profilo di credenziali predefinito di ogni sito di cui è la **Sonda predefinita**. Contano le credenziali SNMP proprie di ogni dispositivo, il suo profilo di credenziali e il profilo predefinito del suo sito, quindi un dispositivo interrogato in v2c può comunque inviare i suoi trap come utente SNMPv3 del sito, e un dispositivo non ancora aggiunto può inviare i suoi trap come quello del suo sito. Sulla sonda non va configurato nulla:

1. Assegna al dispositivo, al suo profilo di credenziali o al suo sito l'utente SNMPv3 con cui il dispositivo invia i trap: nome utente, livello di sicurezza e protocolli e passphrase di autenticazione e di privacy (vedi [Credenziali SNMP e profili di credenziali](#credenziali-snmp-e-profili-di-credenziali)).
2. Indirizza i trap SNMPv3 del dispositivo alla sonda. Su Cisco IOS, per esempio:

   ```text
   snmp-server group TRAPS v3 priv
   snmp-server user san-monitor TRAPS v3 auth sha <auth-passphrase> priv aes 128 <priv-passphrase>
   snmp-server host <probe-ip> traps version 3 priv san-monitor
   ```

OneUptime consegna a ogni sonda i suoi utenti SNMPv3 ogni trenta secondi, quindi una credenziale modificata, un profilo modificato o un dispositivo spostato su un'altra sonda vale entro un minuto, mentre il ricevitore continua ad ascoltare. Le credenziali restano cifrate a riposo, come per il polling, e la sonda le tiene solo in memoria e non le registra mai.

Ogni utente arriva con gli indirizzi dei dispositivi che lo portano, e la sonda prova prima gli utenti dei dispositivi che hanno l'indirizzo di origine di un trap, poi gli altri, al massimo 64 utenti con lo stesso nome per trap. Un dispositivo aggiunto tramite il suo nome DNS porta l'indirizzo in cui si risolve il suo nome, cercato di nuovo ogni cinque minuti, quindi il suo utente viene provato per primo per quanti dispositivi condividano il suo nome utente, come succede con un utente comune a tutta la flotta con una passphrase per sito.

**Quali chiavi raggiungono quale sonda.** Una sonda riceve esattamente questi utenti SNMPv3, e nessun altro:

| Credenziali | Consegnate a |
| --- | --- |
| Le credenziali SNMPv3 proprie di un dispositivo | La sonda a cui è assegnato il dispositivo. |
| Il profilo di credenziali indicato da un dispositivo | La sonda a cui è assegnato il dispositivo. |
| Il profilo di credenziali predefinito di un sito | La sonda di ogni dispositivo del sito, e la **Sonda predefinita** del sito stesso, anche prima che venga aggiunto un dispositivo del sito. |

Gli altri profili di credenziali di un progetto, il profilo predefinito di un altro sito e quello di un sito che eredita la sua sonda soltanto da un sito padre non raggiungono alcuna sonda. Gli utenti di un progetto non raggiungono mai la sonda di un altro progetto. Una sonda globale riceve gli utenti di ogni progetto che la usa, ciascuno con i progetti che lo possiedono, e un trap firmato con uno di essi viene conservato solo in un progetto le cui credenziali l'hanno firmato: i dispositivi di un progetto non ricevono mai i trap di un altro progetto, da qualunque indirizzo inviino.

Il ricevitore accetta i protocolli del polling: autenticazione MD5, SHA-1, SHA-256 e SHA-512, e privacy DES, AES-128 e AES-256. Un trap deve arrivare con almeno la sicurezza per cui è configurato il suo utente: i trap di un utente authPriv vengono rifiutati se arrivano non autenticati o non cifrati.

**Trap, inform e ID del motore della sonda.** Un trap è autenticato con l'ID del motore SNMP del dispositivo stesso, quindi non c'è nulla da configurare. Un inform è autenticato con l'ID del motore della sonda, che la maggior parte dei dispositivi trova da sé. Alcuni hanno bisogno che venga digitato: su Cisco IOS, inserisci `snmp-server engineID remote <probe-ip> <engine-id>` prima di creare l'utente. Apri **Monitor → Impostazioni → Sonde** e scegli la sonda: la sua scheda **Trap SNMP** mostra l'ID del motore da copiare. Quello di una sonda globale si trova nella colonna **ID del motore SNMPv3** dell'elenco **Sonde globali**, nella stessa pagina, e nella pagina **Log** di ogni dispositivo che la usa. È ricavato dall'ID della sonda, quindi resta lo stesso dopo riavvii, aggiornamenti e tra le repliche della sonda; imposta `PROBE_SNMP_ENGINE_ID` per sceglierne un altro.

Gli inform vengono confermati, sia in v2c sia in v3. Un inform inviato di nuovo perché la sua conferma è andata persa viene confermato di nuovo e registrato una volta sola.

**La finestra temporale.** Come `snmptrapd` di Net-SNMP, il ricevitore rifiuta un trap i cui boot e il cui tempo del motore tornano indietro di oltre 150 secondi rispetto all'ultimo trap del dispositivo: una copia ripetuta o in ritardo, oppure un dispositivo riavviato senza contare il riavvio nei boot del motore. Un inform deve essere entro 150 secondi dal tempo della sonda stessa.

**I trap SNMPv3 rifiutati** non vengono mai inoltrati e nulla di ciò che contenevano viene conservato o registrato: solo da dove sono arrivati, con quale utente sono stati inviati e perché. La scheda **Trap SNMP** della sonda elenca quelli dell'ultimo giorno, per esempio «12 trap SNMPv3 da 10.20.0.5 non sono riusciti: utente sconosciuto «san-monitor»», ciascuno con i dispositivi da cui è arrivato, collegati alle loro pagine, e con ciò che va cambiato. La scheda nomina solo i dispositivi che puoi leggere, quindi chi può leggere la sonda ma non i suoi dispositivi vede ogni rifiuto tramite il suo indirizzo. Le pagine **Panoramica** e **Log** di un dispositivo dicono lo stesso dei trap arrivati dal dispositivo: dal suo hostname, da uno dei suoi **Altri indirizzi** o dall'indirizzo in cui si risolve il suo nome DNS, che OneUptime cerca mentre associa i trap ai dispositivi. Lì, un inform inviato a un altro ID del motore mostra con sé l'ID del motore della sonda, da copiare. Un trap accettato da quell'indirizzo con quell'utente lo cancella.

Una sonda che esegue più repliche ha un ricevitore di trap in ciascuna, e ciascuna vede solo i trap che la raggiungono. La scheda li mostra tutti insieme: i rifiuti di ogni replica, contati su tutte, quando una di esse ha accettato un trap l'ultima volta e perché una non può restare in ascolto, se non può. Una replica che smette di inviare rapporti, come un pod sostituito, esce entro due minuti.

Una sonda globale serve molti progetti, quindi non ha una scheda simile. Ciò che rifiuta viene suddiviso per progetto all'arrivo, e ogni progetto vede solo i rifiuti dagli indirizzi dei propri dispositivi, inseriti o risolti dai loro nomi DNS, nelle pagine di quei dispositivi. Un rifiuto da un indirizzo che nessun dispositivo della sonda ha, o che hanno dispositivi di più progetti, in qualunque modo ciascuno lo abbia, non viene mostrato ad alcun progetto: un nome DNS che si risolve in un indirizzo che ha il dispositivo di un altro progetto non mostra il rifiuto a nessuno dei due. Un trap inviato con un nome utente che il tuo progetto non ha risulta come utente sconosciuto, qualunque altra cosa abbia trovato la sonda, perché è ciò che il tuo progetto cambierebbe.

| Motivo | Cosa cambiare |
| --- | --- |
| Utente sconosciuto | Nessun dispositivo della sonda ha un utente SNMPv3 con quel nome. Aggiungilo alle credenziali del dispositivo, al suo profilo di credenziali o al profilo predefinito del suo sito, oppure correggi il nome sul dispositivo. |
| Passphrase o protocollo di autenticazione errati | Rendi la passphrase e il protocollo di autenticazione del dispositivo uguali a quelli che OneUptime ha per quell'utente. |
| Passphrase o protocollo di privacy errati | Rendi la passphrase e il protocollo di privacy del dispositivo uguali a quelli che OneUptime ha per quell'utente. |
| Fuori dalla finestra temporale | L'orologio del motore del dispositivo è tornato indietro. I suoi trap tornano a essere accettati appena conta un riavvio nei boot del motore. |
| Inviato a un altro ID del motore | Un inform è stato inviato a un ID del motore diverso da quello della sonda. Dai al dispositivo l'ID del motore della sonda. |
| Meno sicurezza di quella configurata per l'utente | Imposta il livello di sicurezza dei trap del dispositivo su quello che OneUptime ha per l'utente. |

Nella cronologia dei trap, un trap SNMPv3 dice cosa è arrivato, accanto al suo OID e ai suoi varbind: la versione 3, l'utente con cui è stato autenticato, se era anche cifrato e l'ID del motore del dispositivo che l'ha inviato.

### Come i trap vengono abbinati ai monitor

I trap vengono abbinati tramite l'inventario dei dispositivi:

1. Un trap arriva al ricevitore di una sonda, che attende fino a un secondo altri trap e li inoltra insieme a OneUptime, nell'ordine in cui li ha ricevuti.
2. OneUptime cerca i dispositivi di rete assegnati a quella sonda il cui hostname, o uno dei cui **Altri indirizzi**, è l'indirizzo IP di origine del trap, o il cui nome DNS si risolve in esso.
3. Il trap viene registrato nella cronologia dei trap del dispositivo, e ogni monitor del dispositivo di rete su un dispositivo corrispondente lo valuta rispetto ai suoi criteri, di solito un filtro **Trap SNMP ricevuta (OID della trap)**. Su un server self-hosted con l'acquisizione della telemetria disattivata (`DISABLE_TELEMETRY_INGESTION=true`), i trap non vengono registrati, ma i monitor li valutano ancora e aprono incidenti e avvisi. Il log di un trap passa per i [filtri di scarto e le regole di mascheramento](/docs/telemetry/drop-filters-and-scrub-rules) del progetto e per le sue [pipeline dei log](/docs/telemetry/log-pipelines) come ogni altro log; i monitor valutano il trap stesso, anche quando il suo log viene scartato.

L'abbinamento avviene per indirizzo, non per credenziali, quindi anche un dispositivo solo ping può ricevere trap v1 e v2c: un dispositivo per cui non hai credenziali di lettura può comunque inviarli. Un trap SNMPv3 ha bisogno anche dell'utente con cui è firmato (vedi [Trap e inform SNMPv3](#trap-e-inform-snmpv3)), e poi viene abbinato anche per indirizzo, e per chi l'ha firmato quando più dispositivi condividono l'indirizzo. Registra il dispositivo con l'indirizzo da cui invia i trap, o aggiungi quell'indirizzo ai suoi **Altri indirizzi** nella sua pagina **Impostazioni**. I trap generici SNMPv1 (coldStart, linkDown, linkUp e così via) vengono convertiti nei loro OID di notifica SNMPv2 standard, quindi linkDown corrisponde all'OID di trap `1.3.6.1.6.3.1.1.5.3` qualunque sia la versione SNMP.

Un dispositivo aggiunto tramite il suo nome DNS viene abbinato tramite l'indirizzo a cui la sua sonda lo ha interrogato l'ultima volta e tramite l'indirizzo in cui si risolve il suo nome, che OneUptime cerca con il resolver del server stesso quando nessun dispositivo ha l'indirizzo del trap come hostname o tra i suoi **Altri indirizzi**. Cerca i nomi di una sonda due alla volta, quindi il resto del server non li aspetta mai. Ogni risposta viene tenuta per cinque minuti e poi cercata di nuovo in background finché vale ancora, e finché il DNS non risponde, l'ultima risposta continua a valere fino a un giorno. Un nome che non ottiene risposta viene richiesto di nuovo dopo trenta secondi. Un trap che può venire da un dispositivo il cui nome non ha ancora risposta la aspetta fino a dieci minuti, e i trap successivi dallo stesso indirizzo aspettano dietro di lui, quindi vengono valutati in ordine. I messaggi syslog e i record di flusso che la sonda inoltra vengono abbinati allo stesso modo, ma aspettano al massimo cinque secondi; i nomi rimasti senza risposta fino ad allora continuano a risolversi per quelli che seguono.

**Dispositivi che inviano da un unico indirizzo.** Alcuni dispositivi inviano i loro trap da un indirizzo che condividono: i blade dall'indirizzo di gestione del loro chassis, i membri di un cluster da un indirizzo virtuale, i dispositivi dietro un NAT. Un trap v1 o v2c non porta altro che quell'indirizzo, e va a ogni dispositivo che lo ha, quindi un monitor di ciascuno può aprire un incidente. Un trap SNMPv3 è firmato, e va al dispositivo da cui proviene. Tra i dispositivi che hanno il suo indirizzo, va solo a quelli di un progetto le cui credenziali l'hanno firmato, poi a quello i cui polling leggono l'ID del motore da cui è stato inviato, poi a quello che porta le credenziali che l'hanno firmato. La **Panoramica** di un dispositivo mostra il suo **ID del motore SNMPv3** appena un polling lo legge, qualunque sia la versione SNMP con cui il dispositivo viene interrogato: un polling SNMPv3 lo apprende dall'agente del dispositivo, e un polling v1 o v2c chiede all'agente il suo `snmpEngineID` tramite la community del dispositivo o, quando la vista SNMP della community lo esclude, tramite la discovery del motore SNMPv3 all'indirizzo del dispositivo, che non richiede credenziali. Solo il polling del dispositivo stesso lo imposta, mai un trap. Quindi dai a ogni dispositivo il suo utente SNMPv3, o lascia che i suoi polling leggano il suo ID del motore: i dispositivi che condividono l'utente predefinito di un sito vengono distinti appena tutti tranne uno sono stati interrogati. Un trap che nulla distingue va a ogni dispositivo che ha l'indirizzo, come un trap v2c.

**Un dispositivo non ancora aggiunto.** Un trap da un indirizzo che non è di alcun dispositivo viene conservato come proveniente da un'origine sconosciuta, e la pagina **Eventi** della rete elenca l'indirizzo in **Invia syslog o trap SNMP, non ancora un dispositivo**, che il trap sia un evento o un trap proprio di un fornitore che è solo nei Log. **Aggiungi come dispositivo**, lì o sul suo evento, apre il modulo con l'indirizzo e la sonda già compilati. Sulla sonda propria di un progetto ogni trap di questo tipo viene conservato. Su una sonda globale viene conservato solo un trap SNMPv3 firmato con le credenziali di un progetto, in quel progetto, finché ha un dispositivo sulla sonda o un sito di cui è la sonda predefinita: un trap v1, v2c o non autenticato potrebbe essere di chiunque, e non viene conservato da nessuna parte. Un trap firmato con il profilo di credenziali predefinito di un sito compila anche quel sito, così il nuovo dispositivo viene interrogato dalla sonda predefinita del sito con quel profilo, come i suoi vicini.

#### Esempio: aprire un incidente su linkDown

- **Tipo di filtro**: Trap SNMP ricevuta (OID della trap)
- **Condizione del filtro**: Uguale a
- **Valore**: `1.3.6.1.6.3.1.1.5.3`

Il filtro offre anche Contiene, Inizia con e Finisce con, quindi un solo criterio può intercettare una famiglia di trap enterprise tramite il prefisso dell'OID.

#### Esempio: distinguere eventi che condividono lo stesso OID di trap

Alcuni produttori inviano ogni evento come lo stesso trap e mettono l'evento in un varbind di testo: ogni notifica di un Sophos Firewall è `sfosNotification` (`1.3.6.1.4.1.2604.5.1.8.1.1`) con il messaggio in `sfosTrapMessage` (`1.3.6.1.4.1.2604.5.1.8.1.2`). Combina i due in un criterio:

- **Trap SNMP ricevuta (OID della trap)**: Uguale a `1.3.6.1.4.1.2604.5.1.8.1.1`
- **Valore del varbind della trap SNMP**: OID del varbind `1.3.6.1.4.1.2604.5.1.8.1.2`, Contiene `IPSec`

Un filtro negativo (Non contiene, Diverso da, È vuoto) è soddisfatto solo quando nessun varbind nell'ambito corrisponde alla sua forma positiva. Lascia vuoto l'OID del varbind per cercare in tutti i varbind che porta il trap.

## Variabili dei modelli per gli avvisi

I modelli di incidente e di avviso di un monitor del dispositivo di rete possono usare queste variabili:

| Variabile | Descrizione |
| --- | --- |
| `{{isOnline}}` | Se il dispositivo è raggiungibile via ping o SNMP (true o false) |
| `{{responseTimeInMs}}` | La durata del walk SNMP in millisecondi |
| `{{failureCause}}` | Il messaggio di errore quando il walk SNMP è fallito |
| `{{isTimeout}}` | Se il walk SNMP è andato in timeout (true o false) |
| `{{oidResponses}}` | Le risposte degli OID, come array |
| `{{OID_NAME}}` | Il valore di un OID, per nome: `{{sysUpTime}}` |
| `{{sysName}}` | Il nome del dispositivo dal gruppo di sistema SNMP |
| `{{sysDescr}}` | La descrizione del dispositivo dal gruppo di sistema SNMP |
| `{{sysObjectId}}` | L'OID enterprise del produttore (l'impronta del dispositivo) |
| `{{sysLocation}}` | La posizione del dispositivo dal gruppo di sistema SNMP |
| `{{downInterfaces}}` | Le interfacce attive a livello amministrativo ma inattive a livello operativo, ciascuna con `name`, `alias` e `interfaceIndex` |
| `{{interfacesTotal}}` | Quante interfacce sono state sottoposte a walk |
| `{{interfacesUp}}` | Le interfacce attive a livello amministrativo e operativo |
| `{{interfacesDown}}` | Le interfacce attive a livello amministrativo ma inattive a livello operativo |
| `{{interfaceWalkFailure}}` | Il messaggio di errore quando il walk delle interfacce è fallito |
| `{{trapOid}}` | L'OID del trap, nei controlli attivati da un trap |
| `{{trapSourceIp}}` | L'indirizzo da cui è arrivato il trap, nei controlli attivati da un trap |
| `{{trapVarbinds}}` | I varbind che portava il trap, ciascuno con `oid` e `value` |
| `{{trapInterface}}` | L'interfaccia di cui parla un trap: il nome che riporta, o quello che la lettura del dispositivo ha registrato per il suo indice |
| `{{trapAlarmCounter}}` / `{{trapAlarmDirection}}` | Su un allarme RMON (un allarme di port-monitor MDS), il contatore che ha superato la soglia, e `rising` o `falling` |
| `{{trapAlarmValue}}` / `{{trapAlarmThreshold}}` | Su un allarme RMON, il valore del contatore e la soglia superata |
| `{{tables.<key>.rowCount}}` | Le righe sottoposte a walk in una [tabella SNMP](#tabelle-snmp), per chiave: `{{tables.ipsec_tunnels.rowCount}}` |
| `{{tables.<key>.unhealthyRowCount}}` / `{{tables.<key>.unhealthyRows}}` | Le righe con uno stato al di fuori dei loro valori sani, ciascuna con `name`, `index` e `values.<column>` |
| `{{tables.<key>.rows}}` | Ogni riga (fino a 50), ciascuna con `name`, `index` e `values.<column>`, con i nomi delle colonne in minuscolo e gli spazi come `_` |
| `{{snmpTable}}` / `{{snmpTableRow}}` | In un avviso per riga (Row `*`), la tabella e la riga di cui si tratta |

`{{isOnline}}` viene compilata a ogni polling. Tutte le altre variabili vengono dal walk SNMP, quindi in un polling solo ping sono tutte vuote: scrivi modelli che inizino con `{{isOnline}}` e il nome del dispositivo se l'ambito di una policy può includere dispositivi senza credenziali. Le variabili delle interfacce e di sistema richiedono anche il walk delle interfacce attivo, e le variabili dei trap vengono impostate solo quando un trap ha attivato il controllo. Un titolo di incidente come questo:

```text
{{downInterfaces.0.name}} on {{sysName}} is down
```

diventa «Gi0/1 on core-switch-01 is down». [Modelli di incidenti e avvisi](/docs/monitor/incident-alert-templating) spiega i modelli in generale.

## Topologia della rete

**Rete → Topologia → Topologia del dispositivo** è una mappa in tempo reale della tua rete, costruita dai vicini LLDP che raccolgono i walk delle interfacce, con l'aggiunta di CDP nei parchi Cisco. I dispositivi gestiti sono pieni e i peer LLDP non gestiti sono vuoti; il colore di un nodo è lo stato del suo dispositivo, e un clic su un dispositivo gestito lo apre.

Perché la mappa si riempia:

- Dai ai dispositivi le credenziali SNMP. Le tabelle dei vicini vengono dal walk, quindi un dispositivo solo ping compare sulla mappa ma non riporta vicini propri.
- Mantieni **Walk Interfaces** attivo nelle impostazioni di polling dei dispositivi: le tabelle dei vicini vengono sottoposte a walk insieme alle interfacce.
- Attiva LLDP, o CDP sui dispositivi Cisco, sui dispositivi stessi.
- Su una rete Meraki, collega la dashboard. Una [connessione Meraki](/docs/monitor/network-traffic#cisco-meraki-senza-netflow) disegna i cavi che Meraki conosce, compresi quelli di un MX che risponde solo al ping.

Fai clic su un peer non gestito e **Aggiungi al monitoraggio** lo registra come dispositivo interrogato dalla sonda. Prende la sonda su cui concordano i suoi vicini, quindi riceve il ping fin dal suo primo polling, e puoi aggiungere le credenziali più tardi se risulta che ha SNMP.

### Forme e icone dei ruoli dei dispositivi

Ogni ruolo del dispositivo ha una forma e può avere un'icona disegnata all'interno, entrambe impostate in **Rete → Impostazioni → Ruoli dei dispositivi**. La forma dice dove si trova un dispositivo nella rete e l'icona dice che cos'è, così i ruoli che condividono una forma, come una stampante, un chiosco e una cassa, si distinguono a colpo d'occhio.

Scegli un'icona tra le 29 che OneUptime disegna: **Sulla mappa** mostra il ruolo come lo disegnerà la mappa, e **Rimuovi icona** lascia al ruolo solo la sua forma. Un nuovo ruolo parte dall'icona che suggerisce il suo nome, quindi "Lobby Kiosk" parte dal chiosco. I ruoli predefiniti hanno le loro icone, e i ruoli creati prima delle icone hanno ricevuto quella suggerita dal loro nome, quando ne suggerisce una.

La mappa disegna l'icona appena lo zoom permette di leggere i nomi, al posto del numero di interfacce, che resta nel tooltip e nel pannello. L'icona compare anche nella legenda, nell'esportazione PDF, nell'elenco dei dispositivi e nelle pagine di ogni dispositivo. Le icone sono disegnate da OneUptime, non caricate, quindi prendono il colore dello stato del dispositivo, restano nitide a qualsiasi zoom e si stampano come appaiono.

Tramite l'API, il campo `topologyIcon` di un ruolo accetta una di queste chiavi: `router`, `switch`, `firewall`, `wireless-access-point`, `load-balancer`, `modem`, `cellular`, `internet`, `cloud`, `server`, `virtual-machine`, `storage`, `desktop`, `laptop`, `mobile-phone`, `tablet`, `ip-phone`, `printer`, `camera`, `display`, `speaker`, `barcode-scanner`, `pos-terminal`, `kiosk`, `ups`, `power`, `sensor`, `iot-device` e `door-access`. Maiuscole e minuscole non contano, un valore vuoto rimuove l'icona e qualsiasi altro valore viene rifiutato.

### Dispositivi rilevati

**Rete → Topologia → Dispositivi rilevati** elenca ogni dispositivo che i tuoi switch, router e controller di rete hanno visto, monitorato o no. Si apre su **Non monitorato**, i dispositivi su cui resta da decidere; **Monitorato**, **Nascosto dalla mappa** e **Tutti** mostrano gli altri. Il pulsante **Dispositivi rilevati** della mappa lo apre e dice quanti dispositivi non sono monitorati; sulla mappa di un sito, apre l'elenco di quel sito. Il **Nome** di un dispositivo è la classificazione che gli hai dato con **Modifica classificazione**, altrimenti il suo nome host, il suo indirizzo IP o il suo indirizzo MAC, mai il suo produttore. Accanto ci sono **Indirizzo IP**, **Indirizzo MAC**, **Fornitore**, **Visto su** (lo switch, la sua porta e la VLAN), **Visto l'ultima volta** e **Stato**: **Monitorato**, con un link al dispositivo, **Solo rilevato**, **Nascosto dalla mappa** o **Non visto di recente**. La ricerca trova un dispositivo per nome, indirizzo IP, fornitore o indirizzo MAC, con o senza separatori. **Visto l'ultima volta** dice quando un dispositivo c'era l'ultima volta.

Seleziona dei dispositivi, o tutti quelli che corrispondono alla ricerca, poi:

- **Aggiungi al monitoraggio** li importa come si importano gli host di una scansione (vedi [Importare ciò che una scansione ha trovato](#importare-ciò-che-una-scansione-ha-trovato)), con le stesse scelte: ogni quanto vengono controllati e se ognuno riceve un monitor da un modello di monitor. Un **Ruolo del dispositivo** dice cosa sono, e un **Profilo di credenziali SNMP** li interroga con una walk; senza profilo, un dispositivo riceve il ping, ed è interrogato con il profilo predefinito del suo sito quando il sito ne ha uno. Ogni dispositivo entra nel sito in cui è stato visto, conserva l'indirizzo MAC con cui è stato visto e viene interrogato dalla sonda dello switch che l'ha visto. Un dispositivo già aggiunto che non ha ancora un monitor ne riceve uno dal modello che scegli, e nient'altro cambia: la finestra nomina a parte i nuovi dispositivi e quelli che ricevono un monitor, e si apre su **Un monitor per ogni dispositivo** quando tutti i dispositivi selezionati sono già aggiunti. Un dispositivo che ha già un monitor resta fuori, e così un dispositivo che non ha ancora un indirizzo IP, finché la tabella ARP di un router o un controller di rete non ne segnala uno: la finestra li nomina entrambi, con il motivo. Niente viene aggiunto due volte: un dispositivo il cui indirizzo MAC appartiene già a un dispositivo del progetto, o il cui indirizzo IP appartiene già a un dispositivo del suo sito, mostra **Già aggiunto**. L'importazione viene eseguita sul server, quindi puoi chiudere la finestra: l'elenco mostra l'importazione finché non è terminata.
- **Nascondi dalla mappa** li toglie dalla mappa della topologia per tutti nel progetto, dopo la tua conferma. Non viene eliminato nulla, e un dispositivo monitorato non viene mai nascosto: la mappa lo disegna come il dispositivo che è, e il suo monitoraggio non cambia. **Mostra sulla mappa** li rimette, e **Mostrali**, accanto al conteggio dei nodi nascosti della mappa, mostra di nuovo in una volta tutti i nodi nascosti del progetto.

I pulsanti di una riga fanno lo stesso per un solo dispositivo. Sulla mappa, l'indirizzo IP di un nodo è disegnato sotto il suo nome, e la ricerca trova un nodo anche per indirizzo IP o indirizzo MAC, comunque lo abbia scritto uno switch. Fai clic su un dispositivo rilevato sulla mappa e il suo pannello offre **Aggiungi al monitoraggio**, che lo aggiunge allo stesso modo, oltre a **Nascondi dalla mappa**.

Un dispositivo non visto da 30 giorni viene rimosso dall'elenco e dalla mappa, a meno che non sia monitorato, classificato o aggiunto o modificato da qualcuno. La riga sotto l'elenco dice per quanto restano i dispositivi; i Proprietari del progetto e gli Amministratori del progetto cambiano questa durata in **Altre impostazioni → Dispositivi non visti → Rimuovi dopo**: 7, 14, 30, 60, 90, 180 o 365 giorni, oppure **Mai**. L'elenco viene controllato ogni ora, e nulla di ciò che uno switch o un controller ha visto viene rimosso finché non segnala nulla. Un dispositivo rimosso che viene visto di nuovo torna come nuovo, mostrato sulla mappa anche se prima era nascosto. I dispositivi rimossi restano nel database per 30 giorni e poi vengono eliminati definitivamente, su ogni installazione, comprese quelle self-hosted.

### Scegliere il layout con cui si apre la mappa

**Map options → Arrange the map** dispone la mappa come **Automatico**, **By network layer**, **Concentric**, **Hub and spoke** o **Parent and child**. La mappa si apre sul layout contrassegnato come **Predefinito**: **Automatico** per tutti i dispositivi e **By network layer** per un sito, a meno che il progetto non abbia scelto un layout per tutti. Chiunque può cambiare layout mentre guarda; la volta successiva la mappa si apre di nuovo su quello predefinito.

I Proprietari del progetto e gli Amministratori del progetto scelgono il layout predefinito: passate a un layout e selezionate **Make default for everyone**. Da quel momento ogni vista della mappa dei dispositivi si apre su di esso: **Topologia del dispositivo**, un sito nella **Mappa** e la scheda **Rete** di **Topologia**. Sul layout predefinito, **Clear default** riporta ogni mappa al proprio layout predefinito. Le posizioni trascinate vengono salvate per ogni layout nel vostro browser, quindi la mappa si apre con la disposizione che avete fatto in quel layout.

### Orientarsi in una rete di grandi dimensioni

Nel layout **Parent and child**, un dispositivo con sei o più dispositivi che non hanno nulla sotto di sé li disegna come una griglia compatta sotto di sé invece che in una lunga fila, collegati da linee ad angolo retto che non attraversano alcun dispositivo né il suo nome. Il layout sceglie la forma della griglia che fa stare tutta la mappa sullo schermo alla dimensione più grande.

Un dispositivo con qualcosa sotto di sé ha un pulsante `−` sotto il nome: selezionalo per comprimere il ramo al dispositivo e al numero di dispositivi che contiene, ad esempio `+24`, e seleziona il numero per espanderlo di nuovo. **Comprimi tutti i rami** ed **Espandi tutti i rami**, accanto ai pulsanti di zoom, riducono la mappa al suo schema e la riaprono. Il browser ricorda i rami compressi per ogni sito.

Per esaminare un ramo da solo, fai clic sul suo dispositivo e seleziona **Mostra solo questo ramo**. La mappa mostra quel dispositivo e tutto ciò che sta sotto, con in alto il percorso dalla cima della rete: seleziona un passaggio per allargare la vista al ramo di quel dispositivo, oppure **Mostra tutta la mappa** per rivedere tutto.

La ricerca sposta la mappa sui dispositivi trovati. Le frecce accanto al numero di corrispondenze, o Invio nella casella di ricerca, passano a ogni corrispondenza a turno e la evidenziano con un anello. Nel layout **Parent and child** il percorso dalla cima della rete fino a ogni corrispondenza resta evidenziato, e anche una corrispondenza in un ramo compresso viene contata, con un pulsante che apre i rami in cui si trova.

Dopo aver trascinato dei dispositivi, un selettore in cima alla mappa passa tra **Layout personalizzato · 2 spostati** e **Layout originale**: il layout originale è la mappa come la dispone OneUptime, e il tuo layout personalizzato viene mantenuto finché non torni a esso. **Reset layout** lo elimina.

### Esportare la mappa in PDF

**Esporta PDF**, in cima alla mappa, scarica la mappa che stai guardando come PDF da allegare a una valutazione, a una richiesta di modifica o a una revisione di un incidente, o da leggere offline. Ogni vista della mappa dei dispositivi lo ha: **Topologia del dispositivo**, un sito nella **Mappa** e la scheda **Rete** di **Topologia**.

Il PDF contiene:

- L'intera mappa, non solo la parte sullo schermo, disegnata in vettoriale così resta nitida a qualsiasi zoom. Ogni dispositivo ha il suo nome, la forma del suo tipo con l'icona del suo ruolo all'interno, e il colore del suo stato (Up, Down o Unknown). Ogni collegamento è disegnato nel suo stato, e i dispositivi senza collegamenti sono raggruppati sotto **Not linked to anything**.
- La tua vista della mappa: il layout che hai scelto, i dispositivi che hai trascinato e i tuoi filtri — tipi di nodo nascosti, la VLAN degli endpoint, un filtro di salute o una ricerca, che attenua i dispositivi che non corrispondono. L'intestazione indica quali filtri erano attivi.
- La legenda, e un'intestazione con il progetto, il sito e l'ora dell'esportazione.
- Due tabelle: ogni dispositivo (tipo, categoria, stato, produttore e modello, indirizzo, interfacce e numero di collegamenti), e ogni connessione (la porta a ciascun capo, il suo stato, il suo utilizzo e come è stata trovata).

Un sito piccolo sta in una pagina A4. Una rete più grande riceve una prima pagina più grande, perché i nomi dei dispositivi restino leggibili quando ingrandisci, e le tabelle seguono su pagine A4. Il PDF è sempre chiaro, qualunque tema tu usi, e viene generato nel tuo browser a partire dalla mappa sullo schermo. Il suo testo è in inglese: i nomi in scritture che il suo font integrato non può disegnare, come cinese, giapponese o cirillico, vengono sostituiti, e il PDF lo segnala.

### Ping e traceroute dalla mappa

Un clic su un dispositivo gestito sulla mappa apre il suo pannello, e la sezione **Connettività** del pannello risponde alle due domande che di solito seguono «è attivo?»: com'è andato finora, e posso raggiungerlo adesso.

- **Round-trip time, past hour** è un piccolo grafico del tempo di andata e ritorno del ping del dispositivo dai suoi polling, con i valori attuale, medio e massimo sotto e la peggiore perdita di pacchetti dell'ora accanto. **Apri le metriche** apre la pagina **Metriche** del dispositivo. Un dispositivo che non ha ricevuto ping nell'ultima ora mostra **No ping data in the last hour.**
- **Ping** invia cinque richieste di echo ICMP al dispositivo e riporta se ha risposto, il tempo di andata e ritorno minimo, medio e massimo, il jitter e la perdita di pacchetti. Un dispositivo che risponde ad alcune di esse viene indicato come raggiungibile, con perdita di pacchetti.
- **Traceroute** riporta il percorso dalla sonda al dispositivo salto per salto — il numero del salto, l'host che ha risposto e il suo tempo di andata e ritorno —, con i salti senza risposta indicati come `* * *` e, quando il percorso non ha raggiunto il dispositivo, il salto in cui si è interrotto.

Entrambi partono dalla sonda assegnata al dispositivo, non dal server di OneUptime, quindi la risposta è la vista dal punto in cui il dispositivo viene effettivamente monitorato. La sonda prende in carico la richiesta entro circa dieci secondi e il risultato compare appena risponde. Se la sonda non ha risposto entro due minuti, il pannello lo dice e suggerisce di controllare che la sonda sia online ed esegua una versione che supporta la diagnostica. Un dispositivo senza sonda mostra, al posto dei pulsanti, una nota che rimanda alla sua pagina **Impostazioni**. Eseguire una diagnostica richiede il permesso **Create Network Device Diagnostic**, che hanno i Membri del progetto; senza di esso i pulsanti sono nascosti, ma il grafico del tempo di andata e ritorno resta visibile.

I risultati vengono conservati per due giorni e poi eliminati. Gli stessi strumenti si trovano nella panoramica del dispositivo, nella scheda **Connettività** subito sotto il suo stato e i suoi incidenti e avvisi aperti, per quando arrivi al dispositivo invece che alla mappa. **Ping** e **Traceroute** stanno nell'intestazione della scheda e, accanto al grafico del tempo di andata e ritorno, **Ultimo controllo** mostra l'ultimo ping o traceroute del dispositivo nell'ultima ora, tuo o di un collega: quanto tempo fa è stato eseguito, chi l'ha eseguito e cosa ha trovato. Un controllo che aspetta ancora la sua sonda viene ripreso all'apertura della pagina, e il suo risultato compare appena la sonda risponde. Senza il permesso i pulsanti sono nascosti, ma l'ultimo controllo resta visibile.

### Dispositivi solo ping e la loro porta dello switch

Una cassa, un telefono, un chiosco o una telecamera non parlano né LLDP né CDP, quindi nulla di ciò che riportano può collocarli sulla mappa. Il loro switch però lo sa: ogni switch sottoposto a walk riporta la sua tabella di inoltro, quale MAC ha appreso su quale porta, e la mappa la usa per disegnare il cavo del dispositivo, dallo switch al nodo del dispositivo stesso, con la porta e la VLAN su cui è stato appreso. Il collegamento viene ricavato dall'ultimo walk ogni volta che la mappa si carica, quindi quando il dispositivo passa a un'altra porta o a un altro switch la mappa lo segue al polling successivo.

Per questo la mappa deve sapere quale MAC appreso è quello del dispositivo. Ci sono due modi, e raramente ti serve uno dei due a mano:

- Da una tabella ARP: quando un router del sito, o qualsiasi dispositivo sottoposto a walk il cui walk restituisce una tabella ARP, ha **Collect Connected Endpoints** attivo, la tabella associa ogni indirizzo a un MAC, e un dispositivo registrato il cui hostname è quell'indirizzo riceve il suo **Indirizzo MAC**. Un MAC appreso in questo modo viene corretto quando un walk successivo associa l'indirizzo a un altro MAC; un MAC digitato da te non viene mai toccato. I dispositivi registrati per indirizzo IP, come li importa il rilevamento, non hanno bisogno d'altro.
- Digitandolo: imposta l'**Indirizzo MAC** sul dispositivo, nella sua pagina **Impostazioni** o nella scheda della panoramica, quando il suo hostname è un nome DNS o nessun router del sito viene sottoposto a walk. Sono accettate tutte le grafie consuete.

Anche lo switch a cui è collegato il dispositivo deve avere **Collect Connected Endpoints** attivo: è da lì che viene la porta. Gli indirizzi vengono abbinati all'interno del sito del dispositivo, perché ogni filiale ha il suo `10.0.0.5`; un MAC corrisponde qualunque sia il sito.

Una [connessione Meraki](/docs/monitor/network-traffic#cisco-meraki-senza-netflow) fa tutto questo senza nulla da attivare. L'elenco dei client di Meraki dice su quale switch e porta si trova ogni client, quindi un dispositivo viene collocato non appena quello switch è un dispositivo di rete qui, nello stesso sito. L'elenco dà al dispositivo anche il suo indirizzo MAC, e il nome che Meraki dà a un client è il nome del dispositivo in **Dispositivi rilevati** e sulla mappa, a meno che tu non gli dia una classificazione tua. Viene letto ogni due ore, quindi un nuovo dispositivo può impiegare questo tempo per comparire. Finché Meraki segnala un client, la sua porta prevale su una tabella di forwarding letta da una walk, perché Meraki distingue una porta di accesso da un uplink. Un client Wi-Fi viene collocato sul suo access point solo se è un dispositivo qui: i telefoni di una rete ospiti restano fuori dalla mappa.

La panoramica del dispositivo ha una scheda **Connesso a** che indica lo switch, la porta e la VLAN. Uno switch, un router o un firewall che segnala i propri vicini tramite LLDP o CDP li elenca lì al suo posto: la propria porta, il vicino (un collegamento quando è un dispositivo di qui) e la porta all'altro capo, con **Apri la mappa** accanto. Sulla mappa, il pannello del dispositivo mostra lo stesso sotto **Connesso a**, e il pannello del collegamento dice che è stato appreso dalla tabella di inoltro dello switch. La vista Parent-Child disegna il dispositivo sotto il suo switch. Un collegamento che hai disegnato a mano in **Collegamenti del dispositivo** per la stessa coppia si fonde con quello appreso invece di raddoppiarlo: la porta appresa sostituisce una digitata male, e un padre che hai impostato sul collegamento disegnato a mano viene mantenuto.

![Vista della topologia Parent-Child che disegna una cassa solo ping sotto il suo switch tramite un collegamento appreso](/docs/static/images/NetworkTopologyLearnedLink.png)

![Il pannello del collegamento spiega che lo switch ha appreso l'indirizzo MAC del dispositivo sulla porta Gi0/4](/docs/static/images/NetworkTopologyLearnedLinkDrawer.png)

![La scheda Connected to nella panoramica di un dispositivo indica lo switch, la porta e la VLAN](/docs/static/images/NetworkDeviceConnectedToCard.png)

## Buone pratiche

- **Registra tutto, aggiungi le credenziali dove puoi.** Un dispositivo senza credenziali SNMP ha comunque uno stato, un sito e un posto sulla mappa, quindi non lasciare fuori nulla mentre cerchi una community string.
- **Imposta i valori predefiniti di monitoraggio sui tuoi siti.** Una sonda predefinita e un profilo di credenziali predefinito per sito permettono di aggiungere un nuovo dispositivo con il solo indirizzo, e la rotazione delle credenziali di un intero sito è una sola modifica.
- **Preferisci i profili di credenziali alle credenziali per dispositivo, e SNMPv3 a v2c.** Ruotare una community string tocca allora un solo profilo invece di centinaia di dispositivi, e v3 aggiunge autenticazione e cifratura.
- **Rileva, poi importa.** Una scansione di rilevamento è più veloce e meno soggetta a errori dell'aggiunta manuale dei dispositivi, e tutto ciò che trova viene interrogato dal momento in cui viene importato.
- **Scrivi gli avvisi di una flotta come una policy.** Una policy copre i dispositivi che stai per rilevare oltre a quelli che hai; i monitor costruiti a mano coprono solo quelli che avevi.
- **Registra i dispositivi con l'indirizzo da cui inviano i trap**, o elenca quell'indirizzo in **Altri indirizzi**: i trap vengono abbinati per IP di origine.
- **Mantieni attivo il walk delle interfacce su switch e router, e attiva Collect Connected Endpoints sugli switch e sul router di ogni sito.** Il walk delle interfacce alimenta gli avvisi sulle interfacce, l'utilizzo e la mappa; i walk degli endpoint collocano ogni dispositivo solo ping sulla porta a cui è collegato.
- **Riserva l'override con monitor associato agli apparati che nessuna sonda può raggiungere.** Disattiva il polling, e con esso le interfacce, l'inventario e le metriche proprie del dispositivo.

## Risoluzione dei problemi

:::details Un dispositivo resta In sospeso
Un dispositivo mostra **In sospeso** finché nulla ha ancora riferito su di esso. Leggi il qualificatore accanto allo stato:

- **Polling disattivato**: riattiva **Polling Enabled**. Nulla interroga il dispositivo finché non lo fai.
- **Nessuna sonda**: assegna una sonda. Nulla interroga il dispositivo finché non lo fai.
- **Nessun monitor**: il dispositivo è sull'[override con monitor associato](#loverride-con-monitor-associato) senza nulla di associato. Associa un monitor, o usa **Switch to Probe Polling** perché la sua sonda gli invii il ping.
- Nessun qualificatore: il dispositivo ha una sonda e attende il suo primo polling. Su una flotta grande una sonda distribuisce un numero limitato di dispositivi per ciclo, quindi il primo polling può richiedere più tempo dell'intervallo del dispositivo.

Un dispositivo che riceve solo il ping resta In sospeso anche quando la sua sonda non può inviare ping e il dispositivo non risponde nemmeno sulla porta TCP `80`. La pagina della sonda dice in **Autocontrolli** se può farlo, e perché no.

Se un dispositivo solo ping resta In sospeso per ore mentre i dispositivi con credenziali sulla stessa sonda vanno bene, controlla la versione di quella sonda. Una sonda precedente al polling basato prima sul ping non può inviare il ping a un dispositivo, e affidarle un dispositivo senza credenziali la porterebbe a eseguire il walk con una community predefinita e a segnalare come Down un dispositivo sano. Per questo il server trattiene i dispositivi solo ping da una sonda vecchia e registra un avviso per lotto con il nome della sonda e quanti dispositivi ha trattenuto. Quei dispositivi restano In sospeso, visibilmente in attesa e mai erroneamente Down, finché la sonda non viene aggiornata; poi riferiscono al ciclo successivo senza bisogno di altro.
:::

:::details Un dispositivo è Up ma contrassegnato «SNMP failing»
Il dispositivo risponde al ping e il suo walk SNMP no. In ordine di probabilità:

- Le credenziali sono sbagliate o sono state ruotate. Controlla la [catena delle credenziali](#credenziali-snmp-e-profili-di-credenziali): le credenziali proprie del dispositivo prevalgono sul suo profilo, che prevale su quello del suo sito.
- SNMP non è abilitato sul dispositivo, o l'agente si è fermato.
- Un'ACL o un firewall blocca UDP 161 dalla sonda.
- Per v3, il nome utente, il protocollo o la chiave di autenticazione, il protocollo o la chiave di privacy, o il livello di sicurezza non corrispondono al dispositivo.

Nel frattempo il dispositivo conserva le sue ultime interfacce e il suo ultimo inventario: sono congelati, non cancellati, ed è esattamente ciò che ti dice il contrassegno.
:::

:::details La colonna Interfaces riporta «No SNMP»
Il dispositivo è stato interrogato e non è stato tentato alcun walk, perché non sono state trovate credenziali utilizzabili in nessun punto della sua catena. Aggiungi le credenziali sul dispositivo, puntalo a un profilo di credenziali o imposta un profilo predefinito sul suo sito. È uno stato normale per un telefono, una telecamera o una PDU: non ogni dispositivo ha bisogno del walk.
:::

:::details Le interfacce non compaiono su un dispositivo con credenziali
- Controlla che **Walk Interfaces** sia attivo nelle impostazioni di polling del dispositivo.
- Controlla la variabile di modello `{{interfaceWalkFailure}}` e i log del monitor: il dispositivo potrebbe limitare il sottoalbero IF-MIB per le tue credenziali.
:::

:::details Un dispositivo solo ping non risulta collegato al suo switch
La mappa disegna il cavo di un dispositivo solo ping dalla tabella di inoltro del suo switch, e per questo devono combaciare tre cose:

- Lo switch raccoglie gli endpoint: **Collect Connected Endpoints** attivo nelle sue impostazioni di polling, con credenziali che permettano al walk di riuscire. La panoramica del dispositivo mostra una scheda **Connesso a** appena uno switch lo ha appreso.
- Il MAC del dispositivo è noto: il suo **Indirizzo MAC** è impostato, oppure un router del sito raccoglie gli endpoint e l'hostname del dispositivo è l'indirizzo che la tabella ARP di quel router associa. Un dispositivo registrato per nome DNS senza MAC non può essere abbinato, quindi digita il MAC.
- Lo stesso sito: un indirizzo viene abbinato solo a un dispositivo nello stesso sito dello switch che lo ha appreso. Un dispositivo senza sito viene abbinato per indirizzo solo quando anche quello switch non ha un sito; se lo switch è in un sito, metti il dispositivo nello stesso sito. Un MAC corrisponde qualunque sia il sito.

Il pannello del dispositivo sulla mappa dice quale di questi elementi manca. Su una rete Meraki, l'elenco dei client di Meraki sostituisce i primi due: controlla che lo switch sia un dispositivo di rete qui, nello stesso sito, e calcola due ore perché compaia un nuovo dispositivo.

Se il dispositivo si trova dietro uno switch non gestito o un hub, lo switch gestito apprende su una sola porta ogni MAC che c'è dietro, ed è quella la porta che disegna la mappa: la realtà fisica come la vede lo switch gestito.
:::

:::details Sono stati importati solo alcuni dei dispositivi rilevati
Un'importazione da **Esamina i risultati** risponde a questo nel suo ultimo passo: ogni host che non ha importato e ogni dispositivo importato senza il suo monitor sono elencati sotto il motivo, e un nuovo tentativo riprova solo gli host non riusciti. Per rivederla più tardi, fai clic su **Esamina i risultati** sulla scansione, poi su **Vedi i risultati**.

Per una regola di importazione automatica, il resoconto dell'esecuzione risponde a questo, nella finestra che si apre al termine di un'esecuzione e non in un log. Un'esecuzione che si è fermata al suo limite di lotto lo dice e indica cosa resta: premi di nuovo **Esegui regola** e riprende da dove si era fermata. Un'esecuzione che è terminata ma ha rivendicato meno host di quanti ti aspettavi dice dove è finito il resto: escluso da una regola di esclusione, già registrato a quell'indirizzo, o non corrispondente ai criteri della regola.

Quando i dispositivi ci sono tutti ma i monitor no: dispositivi e monitor sono lavori separati, quindi una regola che ha ricevuto il suo modello di monitor dopo l'importazione dei suoi dispositivi riporta nessun dispositivo importato e solo monitor creati. È la regola che fa esattamente il lavoro rimasto, non un'importazione fallita; vedi [Importare automaticamente con le regole di importazione automatica](#importare-automaticamente-con-le-regole-di-importazione-automatica).
:::

:::details Una tabella SNMP non mostra righe
- Il dispositivo non ha restituito nulla sotto quegli OID di colonna. Eseguine il walk dalla rete della sonda (`snmpwalk -v2c -c <community> <device> <column OID>`): una colonna che il dispositivo non implementa non ha righe.
- La vista SNMP usata dalle tue credenziali potrebbe non includere quel sottoalbero; un utente v3 limitato spesso vede solo il gruppo di sistema e IF-MIB.
- Lo stato dei tunnel Sophos richiede SFOS v20 o successivo; i conteggi dei client Cambium valgono 0 prima del firmware 6.5.3.
- Una tabella Wi-Fi resta vuota finché SNMP non viene attivato dove lo imposta il produttore (vedi [Produttori Wi-Fi supportati](#produttori-wi-fi-supportati)); gli access point Juniper Mist e gli access point AOS 10 di Aruba Central non rispondono affatto a SNMP.
- Una tabella elencata sotto **Waiting for the first walk** non è ancora stata sottoposta a walk; compare dopo il successivo polling SNMP riuscito del dispositivo.
:::

:::details La scheda Transceiver non compare
- Il dispositivo non riporta ottiche, o nessuna che esponga via SNMP. Esegui il walk di ENTITY-SENSOR-MIB dalla rete della sonda (`snmpwalk -v2c -c <community> <device> 1.3.6.1.2.1.99.1.1.1.1`): nessuna riga significa che l'agente non riporta i sensori in quel modo.
- **Walk Interfaces** è disattivo nelle impostazioni di polling del dispositivo: i transceiver vengono letti con il walk delle interfacce e abbinati alle porte che trova.
- La vista SNMP usata dalle tue credenziali potrebbe non includere ENTITY-MIB o la tabella dei transceiver del produttore; un utente v3 limitato spesso vede solo il gruppo di sistema e IF-MIB.
- Uno switch Cambium cnMatrix riporta i suoi transceiver a partire dal firmware 4.5.
:::

:::details I trap non arrivano
- Pubblica e consenti UDP 162 fino alla sonda, o la porta indicata in `PROBE_SNMP_TRAP_RECEIVER_PORT`.
- Controlla che l'hostname del dispositivo, o uno dei suoi **Altri indirizzi**, sia l'indirizzo da cui invia i trap: è così che i trap vengono abbinati ai dispositivi.
- Controlla nella pagina della sonda e nei suoi log gli errori di bind: la porta già in uso, o nessun privilegio per una porta sotto la 1024.
:::

:::details I trap SNMPv3 vengono rifiutati
- Apri **Monitor → Impostazioni → Sonde** e scegli la sonda: la sua scheda **Trap SNMP** elenca ogni origine rifiutata con il motivo e ciò che va cambiato.
- L'utente SNMPv3 deve appartenere a un dispositivo assegnato a quella sonda: le sue credenziali, il suo profilo di credenziali o il profilo predefinito del suo sito. Un utente di un dispositivo assegnato a un'altra sonda non conta.
- Un inform ha bisogno anche dell'ID del motore della sonda, mostrato nella stessa scheda. Un dispositivo a cui ne è stato dato uno sbagliato risulta come se inviasse a un altro ID del motore.
- Su una sonda globale non c'è una scheda simile: le pagine **Panoramica** e **Log** di ogni dispositivo elencano i rifiuti arrivati da esso, anche per un dispositivo aggiunto tramite il suo nome DNS.
- Dopo una modifica, la sonda applica i nuovi utenti entro un minuto.
:::

:::details Testare SNMP dalla rete della sonda
Prima di aggiungere le credenziali a un dispositivo, provale con gli strumenti a riga di comando dalla rete stessa della sonda:

:::tabs
@tab SNMP v2c
```bash
snmpget -v2c -c public 192.168.1.1 1.3.6.1.2.1.1.1.0
```
@tab SNMPv3
```bash
snmpget -v3 -u username -l authPriv -a SHA -A authpassword -x AES -X privpassword 192.168.1.1 1.3.6.1.2.1.1.1.0
```
:::

Una risposta con la descrizione del dispositivo significa che la sonda può eseguirne il walk con quelle credenziali.

Una volta aggiunto il dispositivo, la sua pagina **Walk SNMP** esegue questo test per te dalla sonda, con le credenziali che OneUptime conserva per esso, ed elenca tutto ciò a cui il dispositivo risponde: vedi [Trovare OID con un walk SNMP](#trovare-oid-con-un-walk-snmp).
:::

## Passaggi successivi

:::cards
- [Siti di rete](/docs/monitor/network-sites): Raggruppa i dispositivi in luoghi e riepiloga la loro salute lungo l'albero.
- [Traffico di rete](/docs/monitor/network-traffic): Vedi chi parla con chi dai record di flusso dei tuoi dispositivi.
- [Eventi di rete](/docs/monitor/network-events): Vedi cosa segnalano i tuoi dispositivi nel loro syslog, e ricevi avvisi al riguardo.
- [Guide per fornitore di rete](/docs/monitor/network-vendor-guides): Sophos, Extreme e Cambium, dall'inizio alla fine.
- [Cattura di pacchetti](/docs/probe/packet-capture): Cattura i pacchetti sulla sonda di un dispositivo per Wireshark.
:::
