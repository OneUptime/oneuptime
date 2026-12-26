# Guide per fornitore di rete (Sophos, Extreme, Cambium)

Come monitorare dall'inizio alla fine tre parchi comuni con OneUptime: un Sophos Firewall (XGS, SFOS) con i suoi tunnel IPsec, i suoi collegamenti WAN e il suo SD-WAN; gli switch di Extreme Networks (EXOS / Switch Engine e Fabric Engine / VOSS) con il loro fabric; e gli switch cnMatrix e gli access point Wi-Fi enterprise di Cambium Networks, fino al canale e alla potenza di trasmissione di ogni radio. Copre anche gli switch SAN, Brocade Fabric OS e Cisco MDS 9000, fino agli errori di ogni porta Fibre Channel.

:::cards
- [Sophos Firewall](#sophos-firewall-xgs-sfos): Tunnel, collegamenti WAN, gateway e SD-WAN.
- [Extreme Networks](#extreme-networks-exos-switch-engine-e-fabric-engine-voss): Gli switch, il fabric e il suo hardware.
- [Cambium Networks](#cambium-networks-wi-fi-enterprise-e-cnmatrix): Gli access point fino a ogni radio, e gli switch cnMatrix.
- [Brocade Fabric OS](#brocade-fabric-os): Porte Fibre Channel, ottiche, sensori ed eventi della fabric.
- [Cisco MDS 9000](#cisco-mds-9000): Interfacce Fibre Channel, VSAN, slow drain e allarmi di port-monitor.
:::

## Come funziona

Ogni guida usa gli stessi elementi:

```mermaid title="Gli elementi che usa ogni guida per produttore"
flowchart TB
    Device["Firewall, switch o<br/>access point"]
    Probe["Sonda"]
    Snmp["Modello del produttore:<br/>OID di salute e tabelle SNMP"]
    Syslog["Syslog: pipeline dei log,<br/>monitor log, regole di registrazione"]
    Monitor["Monitor del dispositivo di rete<br/>con gli avvisi consigliati"]
    Incident["Incidenti e avvisi"]
    Device -->|"SNMP"| Probe
    Device -->|"Syslog e trap"| Probe
    Probe --> Snmp
    Probe --> Syslog
    Snmp --> Monitor
    Monitor --> Incident
    Syslog --> Incident
```

- Un [dispositivo di rete](/docs/monitor/network-device-monitor) per apparato, interrogato da una sonda in grado di raggiungerlo, con un modello del produttore che porta gli OID di salute e le [tabelle SNMP](/docs/monitor/network-device-monitor#tabelle-snmp) giusti.
- Un monitor del dispositivo di rete per dispositivo per gli avvisi. Crealo dalla pagina del dispositivo così gli [avvisi consigliati](/docs/monitor/network-device-monitor#pacchetto-di-avvisi-consigliato), compreso un avviso per riga per ogni tabella che sa cosa significa sano, vengono compilati per te. Per una flotta, una [policy di avviso](/docs/monitor/network-device-monitor#policy-di-avviso) ne mantiene uno su ogni dispositivo.
- Per ciò che un produttore riporta solo nei suoi log: il syslog verso la sonda, che OneUptime legge da solo come [eventi di rete](/docs/monitor/network-events), [monitor log con Group By](/docs/monitor/logs-monitor#avvisi-per-gruppo-group-by) per avvisare una volta per tunnel o per gateway, e [regole di registrazione dei log](/docs/telemetry/log-recording-rules) per tracciare i numeri contenuti in quei log.

## Sophos Firewall (XGS / SFOS)

| Cosa vuoi vedere | Da dove viene |
| --- | --- |
| La salute del firewall: memoria, disco, swap, stato HA, servizio IPsec, CPU per core | SNMP, con il modello del produttore **Sophos Firewall (SFOS / XGS)** |
| Lo stato di ogni tunnel IPsec, per nome | La tabella SNMP `ipsec_tunnels` (SFOS v20 e successivi) |
| Lo stato, il throughput, l'utilizzo e gli errori di ogni collegamento WAN | Il walk delle interfacce delle porte WAN |
| La latenza, la perdita di pacchetti e il jitter di ogni collegamento WAN | Monitor Ping e polling del dispositivo dalle sonde di OneUptime |
| Gateway attivi e inattivi, SLA SD-WAN rispettato o no, cambi di percorso SD-WAN | Il syslog del firewall |
| Latenza, jitter e perdita di pacchetti SD-WAN per gateway, come grafici | Regole di registrazione dei log sui log SLA di SD-WAN |

Sophos non riporta la salute dei gateway né quella di SD-WAN via SNMP, in nessuna versione di SFOS: esiste solo nei log del firewall e negli avvisi di Sophos Central, ed è per questo che le ultime tre righe passano dal syslog.

### Registrare il firewall

:::steps
1. Sul firewall, attiva SNMP in **Administration → SNMP**: aggiungi un utente SNMPv3, o una community v2c, e consenti all'indirizzo della sonda di interrogarlo.
2. In OneUptime, vai su **Rete → Dispositivi** e fai clic su **Aggiungi dispositivo**. Digita l'indirizzo di gestione del firewall, scegli una sonda in grado di raggiungerlo e aggiungi le credenziali SNMP in **SNMP**.
3. Nella pagina **Impostazioni** del dispositivo, in **Polling & Data Collection**, applica il modello **Sophos Firewall (SFOS / XGS)** da **Vendor Health Template** e aggiungi le sue tabelle da **Add a Vendor's Tables**. Oppure attiva **Auto-Apply Vendor Health Template**, e il primo polling fa entrambe le cose.
:::

Dopo il polling successivo, la pagina **Tabelle SNMP** del dispositivo elenca ogni connessione IPsec con il suo stato (active, inactive, partially active), e i core della CPU. SFOS numera i suoi core a partire da 196608, ed è per questo che la CPU viene da una tabella e non da un singolo `hrProcessorLoad.1`.

### Avvisare su ogni tunnel IPsec

Nella pagina del dispositivo, fai clic su **Crea monitor**. Gli avvisi consigliati includono **IPsec Tunnels: row unhealthy**, un criterio **Riga della tabella SNMP non integra** sulla tabella `ipsec_tunnels` con Row `*`: apre un incidente per ogni tunnel non attivo, con il nome del tunnel, e risolve ciascuno quando il suo tunnel torna attivo.

Un tunnel che Sophos riporta come attivo ha soltanto le sue associazioni di sicurezza attive. Per dimostrare che il traffico lo attraversa, aggiungi un [monitor Ping](/docs/monitor/ping-monitor) da una sonda in un sito verso un host dall'altra parte di ogni tunnel, e disegna il tunnel come collegamento tra siti in **Rete → Topologia → Collegamenti del sito** tra i due [siti](/docs/monitor/network-sites), associato a quel monitor: il collegamento sulla mappa prende allora il colore del monitor.

### Collegamenti WAN

- **Salute delle porte.** Il walk delle interfacce misura già lo stato, i bit in entrata e in uscita, l'utilizzo e gli errori di ogni porta WAN. Sul monitor del firewall, un criterio **Interfaccia SNMP non attiva** o **Utilizzo dell'interfaccia SNMP (in %)** con **Interfaccia** impostata sul nome della porta WAN, o `*` per ogni porta, avvisa per collegamento.
- **Qualità del percorso.** La latenza, la perdita di pacchetti e il jitter di ogni collegamento si misurano dall'esterno del firewall: un monitor Ping dalle sonde cloud di OneUptime verso l'indirizzo pubblico di ogni collegamento WAN, e un monitor Ping da una sonda del sito verso il gateway di ogni provider. I criteri di perdita di pacchetti e di jitter su quei monitor avvisano per collegamento, e **Rete → Topologia → Matrice di latenza** mostra a colpo d'occhio ogni sonda rispetto a ogni monitor.
- **Traffico.** SFOS esporta NetFlow v5. Invialo alla sonda su UDP 2055, dove il collettore di flussi della sonda ascolta per impostazione predefinita, e la pagina **Traffico** del dispositivo mostra chi parla con chi su ogni collegamento WAN; [Traffico di rete](/docs/monitor/network-traffic) contiene i dettagli.

### Gateway e SD-WAN dal syslog

:::steps
1. Il ricevitore syslog della sonda è attivo per impostazione predefinita. Ascolta sulla porta 5140, su UDP e TCP (`PROBE_SYSLOG_RECEIVER_PORT` lo cambia); pubblica la porta se la sonda gira in Docker. I messaggi vengono abbinati al dispositivo di rete il cui hostname, o uno dei cui **Altri indirizzi**, è l'indirizzo del mittente, e compaiono nelle pagine **Eventi** e **Log** del dispositivo.
2. Sul firewall, in **System services → Log settings**, aggiungi un server syslog che punti alla sonda e a quella porta, e spunta i tipi di log **Event** per IPsec e i gateway e il tipo di log **SD-WAN**: i log SLA restano disattivati finché non lo spunti.
3. Non c'è nulla da analizzare. OneUptime legge i campi `key=value` del firewall come attributi `sophos.*`, e ne ricava tunnel, gateway, cambi di SLA SD-WAN, failover e accessi come [eventi di rete](/docs/monitor/network-events). Apri un log nella pagina **Log** del dispositivo per vedere i nomi esatti degli attributi che produce la tua versione di SFOS.
4. Nella pagina **Eventi** del dispositivo, fai clic su **Crea avviso** e scegli un avviso. Apre un [monitor log](/docs/monitor/logs-monitor) già compilato, con **Raggruppa per attributi** perché ogni tunnel o gateway avvisi per conto suo, e **Risolto per attributi** perché ogni avviso si chiuda quando il firewall ne segnala il ritorno. Le righe qui sotto sono le tre da cui partire.
5. Traccia la qualità di SD-WAN: con il logging SD-WAN attivo, il firewall scrive un riepilogo SLA per profilo e per gateway (`latency`, `jitter`, `packet_loss`). In **Log → Impostazioni → Regole di registrazione**, crea una regola per ogni numero, come la media di `sophos.latency` raggruppata per `sophos.gw_name` e `sophos.profile_name`, poi traccia i risultati, o genera avvisi su di essi con un [monitor delle metriche](/docs/monitor/metrics-monitor) che raggruppa per gateway. [Regole di registrazione dei log](/docs/telemetry/log-recording-rules) illustra questo esempio.
:::

| Avviso | Evento contato | Un avviso per | Chiuso da |
| --- | --- | --- | --- |
| Un tunnel VPN cade | `vpn.tunnel_down` | `vpn.tunnel.name` | `vpn.tunnel_up` |
| Un collegamento WAN cade | `gateway.down` | `network.gateway.name` | `gateway.up` |
| Collegamento SD-WAN sotto il suo SLA | `sdwan.sla_not_met` | `network.gateway.name` | `sdwan.sla_met` |

I primi due sono nell'elenco di **Crea avviso**; per il terzo, apri uno dei suoi eventi e fai clic su **Crea avviso per questo evento**. Gli eventi syslog completano la tabella SNMP: arrivano nel momento in cui un tunnel cade, mentre la tabella coglie anche un tunnel che non si è mai attivato.

### Trap

Ogni notifica Sophos è lo stesso trap, `sfosNotification` (`1.3.6.1.4.1.2604.5.1.8.1.1`), con l'evento come testo in `sfosTrapMessage` (`1.3.6.1.4.1.2604.5.1.8.1.2`). Per avvisare su un tipo di evento, combina **Trap SNMP ricevuta (OID della trap)** Uguale a `1.3.6.1.4.1.2604.5.1.8.1.1` con **Valore del varbind della trap SNMP** su quel varbind, Contiene `IPSec` per esempio. Imposta la destinazione dei trap del firewall su SNMP v2c, oppure su SNMPv3 con l'utente con cui OneUptime esegue il polling del firewall: il ricevitore di trap della sonda accetta trap v1, v2c e v3.

## Extreme Networks (EXOS / Switch Engine e Fabric Engine / VOSS)

| Cosa vuoi vedere | Da dove viene |
| --- | --- |
| EXOS: CPU, temperatura e il suo allarme, stato dell'alimentazione, alimentatori, ventole, memoria per slot, membri dello stack | Il modello **Extreme Networks EXOS / Switch Engine** |
| Fabric Engine: CPU e memoria per slot, sensori di temperatura, ventole, alimentatori, sessione vIST, numero di I-SID | Il modello **Extreme Networks Fabric Engine / VOSS** |
| Ogni adiacenza Fabric Connect (IS-IS), con il nome del suo vicino | La tabella `isis_adjacencies` del modello Fabric Engine |
| Porte, vicini LLDP, la mappa della rete | Il walk delle interfacce, su entrambi |

### Quale modello

Fabric Engine sull'hardware universale di Extreme (le serie 5000 e 7000) riporta lo stesso numero enterprise di EXOS: solo la sua descrizione di sistema (`7520-48Y-8C-FabricEngine (9.0.4.0)`) dice quale sistema operativo è in esecuzione. OneUptime legge entrambi, quindi l'applicazione automatica e il suggerimento della pagina del dispositivo scelgono il modello giusto, e gli switch VSP più vecchi riportano il ramo Avaya/Nortel e vengono riconosciuti direttamente come Fabric Engine.

### Avvisi sul fabric e sull'hardware

Gli avvisi consigliati su uno switch Fabric Engine includono **Fabric Adjacencies (IS-IS): row unhealthy**, un incidente per ogni vicino la cui adiacenza non è attiva. Fabric Engine invia anche un trap quando un'adiacenza cambia, `rcnIsisPlsbAdjStateTrap` (`1.3.6.1.4.1.2272.1.21.0.281`), e un criterio **Trap SNMP ricevuta (OID della trap)** su di esso avvisa in pochi secondi, prima del polling successivo.

Alimentatori, ventole, sensori di temperatura e membri dello stack sono tabelle che dichiarano i loro valori sani, quindi ognuna riceve un avviso per riga negli avvisi consigliati.

### Flussi e Wi-Fi

EXOS e Fabric Engine esportano i flussi come sFlow e IPFIX. Invia sFlow alla sonda su UDP 6343, o IPFIX su UDP 4739, e la pagina **Traffico** del dispositivo mostra il suo traffico; vedi [Traffico di rete](/docs/monitor/network-traffic).

Gli access point IQ Engine (HiveOS) e ExtremeCloud IQ Controller hanno modelli del produttore propri, che riempiono la pagina **Wi-Fi** del dispositivo. [Produttori Wi-Fi supportati](/docs/monitor/network-device-monitor#produttori-wi-fi-supportati) li tratta, insieme a Ubiquiti UniFi, HPE Aruba, TP-Link Omada e Juniper Mist.

## Cambium Networks (Wi-Fi enterprise e cnMatrix)

### Access point

:::steps
1. Attiva SNMP sugli access point. In cnMaestro, SNMP si imposta per gruppo di AP: **Configuration → Wi-Fi Profiles → AP Groups → Management → SNMP**. Attivalo con una community di lettura v2c o un utente SNMPv3.
2. Aggiungi ogni access point con il suo indirizzo di gestione e quelle credenziali, e applica il modello **Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH)**, oppure attiva l'applicazione automatica.
3. Apri la pagina **Wi-Fi** del dispositivo. Mostra quante radio sono accese, i client e gli SSID, poi banda, canale, frequenza, ampiezza del canale, potenza di trasmissione, client, rumore di fondo e airtime di ogni radio, e ogni SSID con i suoi client. La frequenza si ricava dalla banda e dal canale; l'access point non la riporta.
:::

Avvisi utili, tutti sulla tabella `wifi_radios` con Row `*`, così ogni radio avvisa per conto suo:

| Avviso | Criterio |
| --- | --- |
| Una radio spenta | **Riga della tabella SNMP non integra**, parte degli avvisi consigliati |
| Potenza di trasmissione cambiata | **Valore della tabella SNMP**, colonna TX Power, Diverso da la potenza che hai pianificato |
| Una radio affollata | **Valore della tabella SNMP**, colonna Clients, Maggiore di il tuo limite |
| Un canale rumoroso | **Valore della tabella SNMP**, colonna Noise Floor, Maggiore di `-80` |

Ogni valore numerico delle radio è anche una metrica (`oneuptime.monitor.snmp.table.value`, una serie per radio e colonna), quindi canale, potenza e client si possono tracciare nel tempo su una dashboard; un canale che continua a cambiare è il DFS al lavoro.

Cambium riporta il numero totale di client solo dal firmware 6.5.3; i firmware precedenti restituiscono 0.

### Switch cnMatrix

Il modello **Cambium Networks cnMatrix** raccoglie CPU, RAM, flash, temperatura e tensione di alimentazione, e come tabelle le ventole, l'alimentatore ridondante e il consumo PoE di ogni porta. Le porte e i vicini LLDP vengono dal walk delle interfacce, come su qualsiasi switch.

### Allarmi di cnMaestro

cnMaestro può inviare i suoi allarmi, come un access point che va offline, a un webhook HTTPS. Puntalo a un [monitor delle richieste in arrivo](/docs/monitor/incoming-request-monitor) per trasformare quegli allarmi in incidenti di OneUptime accanto ai dati SNMP.

## Brocade Fabric OS

| Cosa vuoi vedere | Da dove viene |
| --- | --- |
| Stato dello switch, firmware, CPU e memoria | SNMP, con il modello del produttore **Brocade Fabric OS (SAN switches)** |
| Lo stato dello switch, i suoi sensori e le sue unità sostituibili (FRU), riga per riga | Le tabelle `switch_status`, `sensors` e `frus` del modello |
| Il tipo di ogni porta Fibre Channel, il motivo per cui una porta inattiva è inattiva, e i suoi errori, frame scartati e attese di credito al secondo | SW-MIB e FCMGMT-MIB, nella pagina **Interfacce** del dispositivo |
| La potenza ricevuta e trasmessa, la temperatura, la tensione e la corrente di polarizzazione di ogni ottica | FA-EXT-MIB, nella scheda **Transceiver** |
| Un collegamento tra switch caduto, la fabric segmentata o riconfigurata, una modifica allo zoning, un avviso MAPS, una FRU cambiata | Trap SNMPv3 |

Ogni switch e director con Fabric OS riporta un ID oggetto di sistema sotto `1.3.6.1.4.1.1588.2.1.1`, quindi il modello si applica a tutti e a nient'altro di Brocade: gli switch VDX e SLX mantengono il loro modello.

### Configurare SNMP su Fabric OS

:::steps
1. Aggiungi un utente SNMPv3 con autenticazione e cifratura, SHA e AES: `snmpconfig --set snmpv3` chiede l'utente, i suoi protocolli e le sue passphrase.
2. Attiva la FA-MIB con `snmpconfig --set mibCapability`. Contiene i contatori di errore a 64 bit di ogni porta e la sua ottica; senza di essa, una porta riporta solo gli errori CRC, gli errori di codifica, i frame di classe 3 scartati e le attese di credito, come contatori a 32 bit.
3. In OneUptime, aggiungi lo switch con il suo indirizzo di gestione e quell'utente. Con **Auto-Apply Vendor Health Template** attivo, il primo polling applica il modello **Brocade Fabric OS (SAN switches)**; altrimenti applicalo da **Vendor Health Template** nella pagina **Impostazioni** del dispositivo.
:::

La pagina **Interfacce** del dispositivo indica allora il tipo di ogni porta Fibre Channel, come E-Port o F-Port, e perché una porta inattiva è inattiva, come dice `switchshow`: No light, No module, Disabled. La sua scheda **Porte Fibre Channel** mostra al secondo gli errori, i frame scartati e i contatori di credito di ogni porta.

Gli errori CRC, le parole di trasmissione non valide, i guasti del collegamento e le perdite di sincronizzazione e di segnale di una porta sono i suoi errori: **Errori dell'interfaccia SNMP (al secondo)** avvisa su di essi, e gli avvisi consigliati includono **Fibre Channel port errors**, oltre un errore ogni dieci secondi. I frame scartati e le attese di credito non sono errori; avvisa su uno di essi con **Contatore Fibre Channel SNMP (al secondo)**.

### Virtual Fabrics

Uno chassis con Virtual Fabrics risponde per ogni switch logico in un proprio contesto SNMPv3: `VF:` e l'ID di fabric dello switch logico. Aggiungi un dispositivo per switch logico, tutti all'indirizzo di gestione dello chassis, e imposta per ciascuno il **Contesto SNMP v3** (`VF:128`, `VF:20`); un dispositivo senza contesto legge lo switch logico predefinito.

### Trap Brocade

Fabric OS invia i suoi trap tramite SNMPv3. Con `snmpconfig --set snmpv3`, aggiungi la sonda come destinatario dei trap per l'utente con cui OneUptime esegue il polling, sulla porta UDP 162: la sonda accetta i trap SNMPv3 degli utenti dei dispositivi che interroga (vedi [Trap e inform SNMPv3](/docs/monitor/network-device-monitor#trap-e-inform-snmpv3)), e i trap di ogni switch logico ne nominano il contesto, quindi scattano solo sul suo dispositivo. Un aggiornamento di Fabric OS può disattivare di nuovo singoli trap: controllali con `snmpconfig --show mibCapability` dopo un aggiornamento, e riattivane uno con `snmpconfig --enable mibCapability -mib_name SW-MIB -trap_name swFCPortScn`.

Gli avvisi consigliati su uno switch Brocade ne includono uno per ogni evento della fabric che conta: **Inter-switch link down** (una E-Port che va offline), **Fabric segmented**, **Fabric reconfigured**, **Zone configuration changed**, **MAPS alert** e **Field-replaceable unit changed**.

## Cisco MDS 9000

| Cosa vuoi vedere | Da dove viene |
| --- | --- |
| CPU e memoria | SNMP, con il modello del produttore **Cisco MDS 9000 (SAN switches)** |
| Alimentatori, moduli e cassetti delle ventole, riga per riga | Le tabelle `power_supplies`, `modules` e `fan_trays` del modello |
| Ogni VSAN, con il suo stato | La tabella `vsans` del modello |
| Il tipo di ogni interfaccia fc, il motivo per cui una inattiva è inattiva, e i suoi errori, frame scartati, perdite di credito e attese di credito al secondo | CISCO-FC-FE-MIB, nella pagina **Interfacce** del dispositivo |
| Le misure e le soglie di allarme di ogni ottica | CISCO-ENTITY-SENSOR-MIB, nella scheda **Transceiver** |
| Allarmi di port-monitor, collegamenti caduti, modifiche a zone, VSAN, fabric e FRU | Trap |

Un MDS condivide il numero enterprise di Cisco con tutti gli altri dispositivi Cisco, quindi OneUptime lo riconosce dal suo modello, o da una descrizione di sistema che inizia con `Cisco NX-OS(tm) m9`: gli switch IOS, IOS-XE e Nexus mantengono il loro modello Cisco.

### Configurare SNMP su NX-OS

:::steps
1. Aggiungi un utente SNMPv3 di sola lettura: `snmp-server user oneuptime network-operator auth sha <auth-passphrase> priv aes-128 <priv-passphrase>`. Il ruolo `network-operator` legge e non può modificare nulla.
2. Invia i trap alla sonda come quell'utente: `snmp-server host <probe-address> traps version 3 priv oneuptime`.
3. Attiva i trap disattivati per impostazione predefinita: `snmp-server enable traps zone`, `snmp-server enable traps vsan`, `snmp-server enable traps fcdomain`, `snmp-server enable traps fspf` e, per le ottiche, `snmp-server enable traps link cisco-xcvr-mon-status-chg`.
4. In OneUptime, aggiungi lo switch con il suo indirizzo di gestione e quell'utente: il modello **Cisco MDS 9000 (SAN switches)** si applica allo stesso modo.
:::

Gli avvisi consigliati su un MDS includono **Credit loss (slow drain)** e **Timeout discards (slow drain)**, una volta per interfaccia: un host o un array che smette di restituire credito di buffer rallenta tutti i flussi dietro di sé, e questi contatori lo mostrano per primi.

### Allarmi di port-monitor

Una policy di port-monitor di un MDS genera un allarme RMON quando un contatore di una porta supera la soglia. Gli avvisi consigliati includono **Port monitor alarm**, il cui avviso nomina il contatore e l'interfaccia, come "Port monitor: Credit loss rising on fc1/5". Una policy che sorveglia lo slow drain:

```text
port-monitor name slow-drain
  logical-type edge
  counter credit-loss-reco poll-interval 1 delta rising-threshold 1 event 4 falling-threshold 0 event 4
  counter timeout-discards poll-interval 60 delta rising-threshold 200 event 4 falling-threshold 10 event 4
port-monitor activate slow-drain
```

## Risoluzione dei problemi

:::details La tabella IPsec Tunnels non ha uno stato
Lo stato dei tunnel richiede SFOS v20 o successivo. Controlla anche che la vista SNMP delle tue credenziali includa l'albero enterprise di Sophos (`1.3.6.1.4.1.2604`): un utente v3 limitato spesso vede solo il gruppo di sistema e IF-MIB.
:::

:::details Dal firewall non arriva alcun syslog
La sonda ascolta il syslog sulla porta 5140, su UDP e TCP, a meno che non sia stata avviata con `PROBE_SYSLOG_RECEIVER_ENABLED=false`: pubblica quella porta, o la tua `PROBE_SYSLOG_RECEIVER_PORT`, se la sonda gira in Docker. I messaggi vengono abbinati a un dispositivo in base all'indirizzo del mittente, quindi l'hostname del firewall in OneUptime, o uno dei suoi **Altri indirizzi**, deve essere l'indirizzo da cui invia il syslog; fino ad allora, sono elencati nella pagina **Eventi** della rete come **Non ancora un dispositivo**.
:::

:::details Uno switch Fabric Engine ha ricevuto il modello EXOS
Il modello viene scelto in base alla descrizione di sistema dello switch. Controlla che la panoramica del dispositivo mostri una descrizione che nomina Fabric Engine (come `7520-48Y-8C-FabricEngine (9.0.4.0)`); se è così, rimuovi gli OID e le tabelle di EXOS e applica **Extreme Networks Fabric Engine / VOSS** da **Vendor Health Template**.
:::

:::details Gli access point Cambium riportano 0 client
Il numero totale di client richiede il firmware 6.5.3 o successivo. Sui firmware più vecchi le radio riportano comunque canale, potenza e rumore di fondo.
:::

## Passaggi successivi

:::cards
- [Monitor dispositivi di rete](/docs/monitor/network-device-monitor): Tutto ciò che raccoglie un dispositivo, e ogni criterio su cui può avvisare.
- [Eventi di rete](/docs/monitor/network-events): Cosa dice il syslog di ogni produttore, come eventi e avvisi.
- [Pipeline dei log](/docs/telemetry/log-pipelines): Scomponi i log del firewall in attributi.
- [Monitor log](/docs/monitor/logs-monitor): Avvisa una volta per tunnel o per gateway.
:::
