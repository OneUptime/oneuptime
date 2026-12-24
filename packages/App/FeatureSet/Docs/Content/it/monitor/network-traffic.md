# Traffico di rete (NetFlow, IPFIX e sFlow)

Router, firewall e switch possono descrivere il traffico che li attraversa come **record di flusso**: chi ha parlato con chi, con quale protocollo e quali porte, attraverso quali interfacce e con quanti byte. Indirizza questa esportazione verso una sonda OneUptime e le pagine **Traffico** mostrano dove va il tuo traffico: gli indirizzi, le conversazioni, le applicazioni e le interfacce più attivi, su qualsiasi intervallo di tempo.

Una pagina Traffico esiste in tre punti:

- **Rete** -> **Traffico**: tutta la rete, i flussi di ogni dispositivo in una sola pagina e ogni indirizzo che invia flussi senza essere ancora un dispositivo.
- La pagina **Traffico** di un sito: i dispositivi di quel sito.
- La scheda **Traffico** di un dispositivo: quel dispositivo, con le sue interfacce. Le catture di pacchetti eseguite sulla sonda del dispositivo sono elencate sotto i flussi, per quando ti servono i pacchetti stessi.

Un parco Cisco Meraki si può leggere anche senza esportare nulla: collega la dashboard di Meraki e le pagine Traffico mostrano uplink, applicazioni e client delle sue appliance così come li riporta Meraki. Vedi [Cisco Meraki senza NetFlow](#cisco-meraki-senza-netflow).

## Cosa mostra la pagina Traffico

- Quattro numeri per l'intervallo: **Traffico** (byte), la velocità **Media** e di **Picco**, e **Flussi** (quanti record di flusso hanno inviato i dispositivi).
- **Traffico nel tempo**, in bit al secondo. Trascina sul grafico per ingrandire un tratto; fai doppio clic su di esso, o usa **Reimposta zoom**, per tornare indietro.
- **Sorgenti principali** e **Destinazioni principali**: i dieci indirizzi che hanno inviato e ricevuto di più.
- **Applicazioni principali**: il traffico per protocollo e porta di servizio, con il nome del servizio che di solito si trova su quella porta (HTTPS è la porta TCP 443).
- **Interfacce principali** nella pagina di un dispositivo: cosa è entrato e uscito da ogni interfaccia, con nome e velocità dalla scansione SNMP del dispositivo. **Dispositivi principali** nella pagina di un sito e in quella della rete.
- **Conversazioni principali**: le dieci coppie di indirizzi più attive, disegnate come diagramma dai mittenti ai destinatari, oppure come elenco.

Fai clic su una riga - un indirizzo, un'applicazione, un'interfaccia, un dispositivo, una banda del diagramma - e tutta la pagina si restringe a quel traffico. Un chip sopra la pagina dice a cosa è ristretta; fai clic sulla sua x per allargarla di nuovo. **Trova un nome o un indirizzo IP** restringe la pagina al traffico verso o da un indirizzo: scrivi l'indirizzo, o parte del suo nome, e sceglilo se ne corrispondono diversi. L'intervallo di tempo e i filtri sono conservati nell'indirizzo della pagina, quindi un link apre esattamente la stessa vista.

Un indirizzo che OneUptime conosce è mostrato con il suo nome, con l'indirizzo accanto. Vedi [Nomi al posto degli indirizzi](#nomi-al-posto-degli-indirizzi).

## Come arrivano qui i flussi

Ogni sonda esegue un raccoglitore di flussi. Ascolta su tre porte UDP, e ogni porta legge ogni formato:

| Porta    | Di solito usata per         |
| -------- | --------------------------- |
| UDP 2055 | NetFlow v5, NetFlow v9      |
| UDP 4739 | IPFIX                       |
| UDP 6343 | sFlow v5                    |

La sonda decodifica i record, rimoltiplica i conteggi campionati per il tasso di campionamento, somma ogni pochi secondi i record di una stessa conversazione e li invia a OneUptime. Ogni record viene associato a un dispositivo in base all'indirizzo da cui il suo dispositivo lo invia - per sFlow, l'indirizzo dell'agente nel datagramma:

1. un dispositivo interrogato dalla sonda il cui hostname è quell'indirizzo (o si risolve in esso), o che lo elenca in **Altri indirizzi** nella sua pagina **Impostazioni**;
2. sulla tua sonda (personalizzata), qualsiasi dispositivo del progetto con quell'indirizzo come hostname o tra i suoi altri indirizzi (se i siti numerano le loro reti allo stesso modo, solo uno in un sito in cui la sonda interroga dispositivi o è la sonda predefinita);
3. altrimenti, sulla tua sonda, i flussi vengono conservati per la pagina Traffico della rete, in **Mittenti di flussi**, finché non indichi a quale dispositivo appartengono. Una sonda globale li scarta.

I flussi sono conservati per 30 giorni, e una pagina mostra al massimo 31 giorni.

## Configurazione

1. **Usa una sonda nella rete del dispositivo.** I flussi sono datagrammi UDP inviati dai tuoi dispositivi, quindi hanno bisogno di una [sonda personalizzata](/docs/probe/custom-probe) che possano raggiungere. Una sonda globale su internet pubblico non li riceverà.
2. **Lascia che i datagrammi raggiungano la sonda.** Consenti UDP 2055, 4739 e 6343 dai dispositivi alla sonda. Una sonda in Docker avviata con la rete dell'host (`--network host`), come mostra la pagina della sonda personalizzata, li riceve così com'è; senza la rete dell'host, pubblica le porte con `-p 2055:2055/udp -p 4739:4739/udp -p 6343:6343/udp`.
3. **Attiva l'esportazione dei flussi sul dispositivo** e inviala all'indirizzo IP della sonda. I comandi per i dispositivi più comuni sono qui sotto. La scheda **Traffico** del dispositivo mostra gli stessi passaggi con le porte della sonda finché non arriva il primo flusso.
4. **Controlla l'indirizzo del dispositivo.** I record vengono associati in base all'indirizzo da cui invia il dispositivo. Se invia da una loopback o da un'interfaccia di gestione che non è il suo hostname, aggiungi quell'indirizzo agli **Altri indirizzi** del dispositivo.

Il raccoglitore è attivo per impostazione predefinita. Le sue impostazioni sono variabili d'ambiente della sonda:

| Variabile                           | Cosa fa                                                             | Predefinito |
| ----------------------------------- | ------------------------------------------------------------------- | ------- |
| PROBE_NETFLOW_RECEIVER_ENABLED      | Impostala su `false` per disattivare il raccoglitore di flussi      | true    |
| PROBE_NETFLOW_RECEIVER_PORT         | La porta NetFlow; `0` smette di ascoltarla                          | 2055    |
| PROBE_IPFIX_RECEIVER_PORT           | La porta IPFIX; `0` smette di ascoltarla                            | 4739    |
| PROBE_SFLOW_RECEIVER_PORT           | La porta sFlow; `0` smette di ascoltarla                            | 6343    |
| PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE | Datagrammi accettati al minuto, su tutti i dispositivi e le porte   | 6000    |

Su `probe-1`, la sonda che un OneUptime self-hosted esegue con Docker Compose, imposta le prime quattro in `config.env` come `GLOBAL_PROBE_1_NETFLOW_RECEIVER_ENABLED`, `GLOBAL_PROBE_1_NETFLOW_RECEIVER_PORT`, `GLOBAL_PROBE_1_IPFIX_RECEIVER_PORT` e `GLOBAL_PROBE_1_SFLOW_RECEIVER_PORT`, poi esegui `npm start`.

Questi 6.000 datagrammi al minuto sono condivisi da tutti i dispositivi che esportano verso la sonda. Una volta esauriti, un dispositivo che ne ha inviato meno di un decimo passa ancora, fino ad altrettanti per tutti questi dispositivi. Con centinaia di dispositivi, aumenta `PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE` o distribuisci i dispositivi su più sonde: i datagrammi oltre il limite vengono scartati, e il log della sonda dice quanti, e quale indirizzo ne ha inviati di più (vedi [Risoluzione dei problemi](#risoluzione-dei-problemi)). Un parco Meraki non ha bisogno di alcuna esportazione: vedi [Cisco Meraki senza NetFlow](#cisco-meraki-senza-netflow).

### Cisco IOS XE (Flexible NetFlow)

Esporta IPFIX verso UDP 4739. Aggiungi l'ultima riga a ogni interfaccia di cui vuoi vedere il traffico: misurare il traffico mentre entra in ogni interfaccia conta ogni conversazione una sola volta.

```text
flow exporter ONEUPTIME
 destination <probe-address>
 source Loopback0
 transport udp 4739
 export-protocol ipfix
 template data timeout 60
 option interface-table
 option sampler-table
!
flow monitor ONEUPTIME
 exporter ONEUPTIME
 cache timeout active 60
 record netflow ipv4 original-input
!
interface GigabitEthernet0/0/0
 ip flow monitor ONEUPTIME input
```

### Cisco IOS (NetFlow v9)

Esporta NetFlow v9 verso UDP 2055.

```text
ip flow-export version 9
ip flow-export destination <probe-address> 2055
ip flow-export source Loopback0
ip flow-export template timeout-rate 1
ip flow-cache timeout active 1
!
interface GigabitEthernet0/0
 ip flow ingress
```

### Arista EOS (sFlow)

Esporta sFlow verso UDP 6343. sFlow campiona un pacchetto ogni N (qui 16384), e le pagine Traffico rimoltiplicano i campioni, quindi i numeri sono stime.

```text
sflow sample 16384
sflow destination <probe-address> 6343
sflow source-interface Loopback0
sflow run
```

### Cisco Meraki MX e Z

Le appliance MX e i gateway per il lavoro da remoto della serie Z esportano NetFlow v9 dalla dashboard di Meraki:

1. Apri **Network-wide** > **General** e trova **Reporting**.
2. Imposta **NetFlow traffic reporting** su **Enabled: send NetFlow traffic statistics**.
3. Inserisci l'indirizzo IP della sonda come **NetFlow collector IP** e `2055` come **NetFlow collector port**, poi salva.

Un MX o uno Z vede solo il traffico che lo attraversa. Il traffico che uno switch tiene all'interno di una VLAN non lo raggiunge mai, quindi non è nell'esportazione.

Per leggere ogni sede senza configurare ogni MX, collega invece la dashboard di Meraki: vedi [Cisco Meraki senza NetFlow](#cisco-meraki-senza-netflow). Il suo traffico non ha conversazioni, quindi i due si completano bene.

### Juniper (J-Flow inline)

Esporta IPFIX verso UDP 4739 dai router MX; usa l'FPC che porta le interfacce che campioni.

```text
set services flow-monitoring version-ipfix template ONEUPTIME ipv4-template
set services flow-monitoring version-ipfix template ONEUPTIME flow-active-timeout 60
set services flow-monitoring version-ipfix template ONEUPTIME template-refresh-rate seconds 60
set chassis fpc 0 sampling-instance ONEUPTIME
set forwarding-options sampling instance ONEUPTIME input rate 1
set forwarding-options sampling instance ONEUPTIME family inet output flow-server <probe-address> port 4739
set forwarding-options sampling instance ONEUPTIME family inet output flow-server <probe-address> version-ipfix template ONEUPTIME
set forwarding-options sampling instance ONEUPTIME family inet output inline-jflow source-address <device-address>
set interfaces ge-0/0/0 unit 0 family inet sampling input
```

### Fortinet FortiGate

Esporta NetFlow v9 verso UDP 2055. Da FortiOS 7.2 in poi il raccoglitore è una voce sotto `config collectors` dentro `config system netflow`.

```text
config system netflow
    set collector-ip <probe-address>
    set collector-port 2055
    set template-tx-timeout 60
end
config system interface
    edit "port1"
        set netflow-sampler both
    next
end
```

### Palo Alto Networks

1. In **Device** > **Server Profiles** > **NetFlow**, aggiungi un profilo con l'indirizzo IP della sonda e la porta `2055`, e imposta l'**Active Timeout** a 1 minuto.
2. In **Network** > **Interfacce**, apri ogni interfaccia di cui vuoi vedere il traffico e scegli il profilo come suo **NetFlow Profile** nella scheda **Advanced**.
3. Esegui il commit.

### MikroTik RouterOS 7

```text
/ip traffic-flow set enabled=yes interfaces=all active-flow-timeout=1m
/ip traffic-flow target add dst-address=<probe-address> port=2055 version=9
```

### pfSense e host Linux

Su pfSense, installa il pacchetto **softflowd** e, in **Services** > **softflowd**, scegli le interfacce, inserisci l'indirizzo IP della sonda e la porta `2055`, e scegli NetFlow versione 9. Su un host Linux, esegui softflowd sull'interfaccia di cui vuoi vedere il traffico:

```bash
softflowd -i eth0 -n <probe-address>:2055 -v 9 -t maxlife=60
```

### Altri dispositivi

Invia NetFlow v5, NetFlow v9 o IPFIX all'indirizzo IP della sonda su UDP 2055 (o 4739), oppure sFlow v5 su UDP 6343. Imposta il timeout attivo dei flussi del dispositivo a 60 secondi e, per NetFlow v9 e IPFIX, invia i suoi template ogni 60 secondi. Le [guide dei produttori di rete](/docs/monitor/network-vendor-guides) coprono Sophos ed Extreme Networks.

## Cisco Meraki senza NetFlow

Un parco Meraki ha una seconda via, senza nulla da configurare sui dispositivi e senza sonda in mezzo: OneUptime legge il traffico dell'organizzazione dall'API della dashboard di Meraki. È adatta a centinaia o migliaia di sedi, dove configurare NetFlow su ogni MX è la parte difficile.

In **Rete** -> **Traffico**, scegli **Collega Meraki**:

1. **Chiave API.** Creane una nella dashboard di Meraki in **Organization** > **API & Webhooks** > **API keys and access**. Basta la chiave di un amministratore in sola lettura. OneUptime la conserva cifrata, non la mostra mai più e la invia solo all'API della dashboard di Meraki della regione della chiave. Se accedi a Meraki da un indirizzo diverso da dashboard.meraki.com, scegli la **Regione della dashboard** in **Altri campi**: la dashboard per Canada, Cina, India o la dashboard FedRAMP degli Stati Uniti.
2. **Organizzazione.** La chiave viene verificata all'apertura del passaggio: sono elencate le organizzazioni che può leggere e, per quella che scegli, la finestra conta le reti e le appliance MX e Z che una lettura coprirà, prima che venga salvato qualcosa.

La prima lettura parte entro un minuto e porta l'ultimo giorno. Da quel momento le pagine Traffico hanno nell'intestazione un selettore **Flows** | **Meraki**. Una pagina si apre su Meraki quando Meraki ha riportato traffico suo nel suo intervallo, e altrimenti sui suoi record di flusso. Una volta scelto uno dei due, le pagine di quel tipo si aprono lì per te in quel browser, e un link a una pagina mantiene la scelta con cui è stato condiviso.

| Sulla pagina | Cosa riporta Meraki | Ogni quanto viene letto |
| --- | --- | --- |
| I quattro numeri, il grafico, **Reti principali** e **Uplink** | L'uso degli uplink di ogni appliance MX e Z (wan1, wan2, cellular), per tutta l'organizzazione in una sola chiamata | Ogni 5 minuti per impostazione predefinita, fino a ogni ora, in finestre di cinque minuti |
| **Applicazioni principali** e **Destinazioni principali** | Le analisi del traffico di ogni rete | Ogni due ore: Meraki le somma su due ore o più |
| **Client principali** | I client di ogni rete e cosa hanno usato | Ogni due ore, con le applicazioni |
| **Uplink WAN** | La perdita e la latenza degli uplink di ogni appliance MX, per l'intera organizzazione con una chiamata | Con l'uso degli uplink, in finestre di cinque minuti |

**Reti principali**, **Applicazioni principali** e **Client principali** elencano i dieci con più traffico. Quando ce ne sono di più, l'elenco dice quanti sono sotto le sue righe e li apre tutti: cercali per nome, ordinali per traffico nei due sensi, in entrata o in uscita, e scorrili pagina per pagina. Un clic su una rete, in **Reti principali** o nell'elenco completo, limita la pagina a quella rete ed elenca i suoi uplink.

Il traffico di un'appliance appartiene al suo dispositivo in OneUptime quando il dispositivo ha il numero di serie o l'indirizzo MAC dell'appliance, oppure quando la scheda Meraki dell'appliance gli è stata associata: allora compare anche nelle pagine Traffico di quel dispositivo e della sua sede, compresi i giorni già letti. Il traffico di un'appliance che non è un dispositivo in OneUptime compare nella pagina della rete.

Un router aggiunto a mano al suo indirizzo WAN non ha niente di tutto questo, quindi la sua pagina Traffico dice che non è collegato a nessuna appliance Meraki. Scegli **Collega a un'appliance Meraki**, scegli l'appliance che gli corrisponde e poi **Collega dispositivo**: le appliance con un nome simile al dispositivo vengono prima, e una che è già un altro dispositivo è elencata ma non si può scegliere. Il numero di serie dell'appliance viene salvato sul dispositivo e il suo traffico degli ultimi 31 giorni passa subito al dispositivo, così il dispositivo, la sua sede e la pagina della rete mostrano gli stessi numeri per lei. **Scollega dispositivo**, sopra il traffico del dispositivo, annulla il collegamento. Collegare spetta a chi può modificare il numero di serie di un dispositivo: i Proprietari del progetto e gli Amministratori del progetto, e i ruoli che possono modificare i dispositivi di rete.

**Uplink WAN** mette gli uplink della pagina uno accanto all'altro sul suo intervallo: ciò che ha trasportato ciascuno, la sua quota, la velocità media e il picco, la latenza e la perdita di pacchetti, con un grafico. Meraki misura perdita e latenza verso un indirizzo su internet, quindi una linea di riserva che non trasporta nulla mostra comunque come sta. Un clic su un uplink lì, o su una riga di **Uplink**, limita l'intera pagina a quell'uplink: i suoi numeri, il suo grafico e le reti che lo usano, così `wan2` nella pagina della rete mostra le sedi che viaggiano su di esso. Applicazioni, destinazioni, client e flussi restano quelli dell'intera rete, perché Meraki li conta per rete.

Ogni lettura elenca anche i dispositivi dell'organizzazione. Un dispositivo Meraki che in OneUptime è un dispositivo di rete prende dalla dashboard ciò che il suo polling lascia vuoto: numero di serie, modello, firmware, indirizzo MAC e il resto ([Attributi di asset dei dispositivi di rete](/docs/inventory/cmdb-sync#attributi-di-asset-dei-dispositivi-di-rete)). La riga della connessione li conta, e la scheda **Inventario** del dispositivo dice, in una riga a sé, quando è stato letto Meraki.

Le stesse letture riempiono la mappa della rete, senza nulla da attivare. Un client di uno switch Meraki viene disegnato sulla porta su cui Meraki lo ha visto l'ultima volta, e un dispositivo qui presente che risponde solo al ping viene disegnato su quella stessa porta: vedi [Dispositivi solo ping e la loro porta dello switch](/docs/monitor/network-device-monitor#dispositivi-solo-ping-e-la-loro-porta-dello-switch). Ogni sei ore, inoltre, a ogni rete con un MX o un MS vengono chiesti i collegamenti, con una richiesta per rete, così il cavo da uno switch al suo MX compare senza che nessuno lo disegni. La riga della connessione dice quanti client e dispositivi sono stati collocati così e quanti dispositivi Meraki con client cablati non sono dispositivi di rete qui: i loro client non hanno dove agganciarsi finché non li aggiungi.

**Aggiungi dispositivi** li aggiunge, insieme a ogni altro dispositivo Meraki che qui non è ancora un dispositivo di rete. La riga della connessione dice quanti sono, con **Aggiungi dispositivi** accanto, e lo offre anche il menu della riga. Scegli i tipi di dispositivo da aggiungere: l'apparecchiatura di rete è spuntata, e le telecamere si aggiungono quando le spunti. Ogni dispositivo viene aggiunto all'indirizzo di gestione che Meraki indica per lui, con il suo nome in Meraki (seguito dalla sua rete quando un altro dispositivo ha già quel nome), con il suo ruolo e con i dati di Meraki già compilati. In **Altri campi**, ogni dispositivo va nel sito che porta il nome della sua rete Meraki, il sito del progetto con quel nome o uno nuovo, e viene interrogato dalla sonda del progetto quando ne ha esattamente una: scegli un'altra sonda, o nessuna.

Niente viene aggiunto due volte: un dispositivo il cui numero di serie, indirizzo MAC o indirizzo è già di un altro dispositivo di rete qui viene lasciato fuori, e così uno che hai archiviato. Un'appliance di sicurezza (MX o Z) non ha un indirizzo in Meraki: aggiungila a mano all'indirizzo a cui la tua sonda la raggiunge e collegala alla sua appliance dalla sua pagina Traffico, e Meraki completa il resto. La finestra dice quanti ne lascia fuori e perché. I dispositivi vengono aggiunti sul server, a tuo nome, fino a 5.000 alla volta: la riga dice a che punto è e, dopo, cosa ha aggiunto e cosa no. Ogni dispositivo parte con il numero di serie e l'indirizzo MAC che Meraki indica per lui, un sito viene aggiunto solo per una rete in cui va un dispositivo, e la riga indica una sola volta ogni motivo per cui dei dispositivi non sono stati aggiunti, con quanti sono. Un dispositivo che Meraki riceve più tardi viene contato di nuovo nella riga, e un dispositivo che elimini resta eliminato. Come leggere una connessione, aggiungerne i dispositivi spetta ai Proprietari del progetto e agli Amministratori del progetto.

Meraki concede a ogni organizzazione 10 richieste API al secondo, condivise da tutte le applicazioni che la leggono. OneUptime ne usa al massimo 3, rallenta quando Meraki lo chiede e interrompe una lettura dopo 900 richieste o 6 minuti; la lettura successiva riprende un minuto dopo. Un'organizzazione di 1.200 reti ha gli uplink, e la loro perdita e latenza, letti con una chiamata per finestra ciascuno, e le applicazioni e i client delle sue reti nel corso di alcune letture.

Le connessioni sono elencate in fondo alla pagina Traffico della rete, sotto **Meraki**, ognuna con il suo stato e ciò che ha coperto la sua ultima lettura. Ognuna ha un pulsante per il passo successivo: **Leggi ora** la legge subito, **Attiva** la riattiva quando è disattivata, e **Aggiorna la chiave API** sostituisce una chiave che Meraki ha rifiutato, provando la nuova chiave prima di salvarla. Il suo menu ha **Modifica** (il nome, ogni quanto leggere gli uplink, una nuova chiave), **Aggiungi dispositivi**, **Disattiva** ed **Elimina**. Una lettura che non riesce dice perché, lì e sopra il traffico: una chiave rifiutata, una chiave che non può leggere l'organizzazione, Meraki che chiede a OneUptime di rallentare, o reti con l'analisi del traffico disattivata. Sopra il traffico, **Esamina** porta alla connessione. Solo i Proprietari del progetto, gli Amministratori del progetto e gli Amministratori della rete possono collegare Meraki e modificare o leggere una connessione.

**Chi parla con chi** elenca ciò che ogni rete ha raggiunto: l'host o l'indirizzo, con il protocollo, la porta e l'applicazione visti da Meraki, il traffico in ogni direzione, i flussi e il maggior numero di client in una finestra. È quanto di più vicino a una conversazione offre l'API della dashboard di Meraki: non dice mai quale client ha parlato con cosa, e non conta pacchetti né errori su un uplink. Per vedere ogni conversazione, da indirizzo a indirizzo, con i suoi pacchetti, invia anche NetFlow dalle appliance MX ([Cisco Meraki MX e Z](#cisco-meraki-mx-e-z)): la pagina ha allora entrambi, a un selettore di distanza.

## Indirizzi che non sono ancora dispositivi

I flussi possono arrivare prima che il dispositivo che li invia venga aggiunto a OneUptime. Sulla tua sonda vengono conservati, e la pagina Traffico della rete elenca il loro indirizzo in **Mittenti di flussi**, contrassegnato come **Non ancora un dispositivo**:

- **Aggiungi come dispositivo** apre l'aggiunta del dispositivo con l'indirizzo e la sonda già compilati. I flussi già arrivati restano nella pagina della rete; quelli nuovi vanno al dispositivo.
- **È uno dei miei dispositivi** aggiunge l'indirizzo agli **Altri indirizzi** di un dispositivo: usalo quando un dispositivo già aggiunto invia da un altro indirizzo, come una loopback. I suoi flussi vanno a quel dispositivo dal minuto successivo.

Più dispositivi dietro un unico indirizzo NAT condividono quell'indirizzo, quindi i loro flussi vanno all'unico dispositivo che lo possiede.

## Nomi al posto degli indirizzi

Ovunque una pagina Traffico elenca un indirizzo - gli elenchi principali, le due viste di **Conversazioni principali**, i chip, **Trova** -, mostra prima il nome dell'indirizzo quando OneUptime ne conosce uno, con l'indirizzo accanto: `mumbai-fs01` sopra `10.18.167.35`. Un indirizzo che niente nomina è mostrato così com'è. Sotto il puntatore, un nome accorciato appare per intero.

Un nome viene dalla prima di queste fonti che nomina l'indirizzo:

| Ordine | Da dove viene il nome | Che cosa nomina l'indirizzo |
| ------ | --------------------- | --------------------------- |
| 1 | **Nomi indirizzo** | Un nome che qualcuno ha dato a questo indirizzo in **Rete** -> **Impostazioni** -> **Nomi indirizzo** |
| 2 | Dispositivi di rete | Un dispositivo interrogato all'indirizzo, o che lo elenca in **Altri indirizzi** |
| 3 | Host | Un host il cui agent segnala l'indirizzo |
| 4 | Risorse cloud | Una risorsa cloud per cui il tuo account cloud elenca l'indirizzo |
| 5 | Kubernetes | Un nodo che ha l'indirizzo, poi un pod (un pod sulla rete del suo nodo ha l'indirizzo del nodo) |
| 6 | DNS | Il nome DNS inverso dell'indirizzo, risolto dalla sonda che ha ricevuto i flussi |

Un record nomina solo il traffico di un periodo in cui esisteva: un host visto per la prima volta dopo l'intervallo, o un pod sparito prima, non nomina il traffico di quell'intervallo. Un nome che qualcuno ha dato a una sottorete - `10.18.167.0/24` è «Ufficio di Mumbai» - appare accanto a ogni indirizzo che contiene, mai al posto del nome proprio dell'indirizzo; dove sottoreti con nome si sovrappongono, appare la più stretta.

### Un indirizzo

Fai clic su un indirizzo, o trovalo, e la pagina si restringe a esso, con una scheda sopra i numeri che dice chi è: il nome, da dove viene il nome, l'indirizzo con un pulsante per copiarlo e la sottorete con nome in cui si trova. La scheda propone il passo successivo:

- **Apri l'host**, **Apri il dispositivo** o **Apri la risorsa cloud**, quando il nome è di quel record. Cambia il nome lì.
- **Dai un nome a questo indirizzo**, quando niente lo nomina o solo il DNS. L'indirizzo è già inserito; allargalo a una sottorete, come `10.18.167.0/24`, per dare un nome all'intera sottorete.
- **Modifica nelle impostazioni**, quando il nome è un nome indirizzo. Apre **Nomi indirizzo**, dove si cambia il nome.

**Dai un nome a questo indirizzo** è per chi può aggiungere dispositivi di rete, e **Modifica nelle impostazioni** per chi può modificarli. Chiunque può leggerli vede i nomi.

### Nomi indirizzo

**Rete** -> **Impostazioni** -> **Nomi indirizzo** elenca i nomi che le persone hanno dato a indirizzi e sottoreti che nient'altro nomina: il gateway VPN di un partner, un endpoint SaaS, il Wi-Fi ospiti. **Crea: Nome indirizzo** chiede il nome e un indirizzo IP (`10.0.0.5`, `2001:db8::5`) o una sottorete (`10.18.167.0/24`). Una sottorete è conservata come primo indirizzo e lunghezza, quindi `10.18.167.35/24` è salvata come `10.18.167.0/24`. Ogni indirizzo o sottorete ha un solo nome.

### Nomi DNS dalla sonda

I nomi DNS li risolve la sonda che ha ricevuto i flussi, con il resolver che usa il suo host: dentro la tua rete, dove gli indirizzi privati hanno un nome. La sonda tiene un nome solo quando i record A o AAAA del nome puntano all'indirizzo, quindi un record inverso vecchio o falsificato non nomina niente, e un nome nel file hosts dell'host della sonda è usato così com'è. Invia i nomi con i flussi, e sono conservati con essi: un intervallo mostra i nomi che i suoi indirizzi avevano allora.

Le risoluzioni non trattengono mai i flussi. Gli indirizzi più attivi sono risolti per primi, al massimo 300 al minuto e otto alla volta; un nome è tenuto per un'ora, un indirizzo senza nome per 30 minuti, e una risoluzione fallita è ritentata dopo 5 minuti. Gli indirizzi di loopback, link-local, multicast e broadcast non sono mai risolti. Le sonde globali di un OneUptime ospitato, condivise da tutti gli account, risolvono solo indirizzi pubblici; le tue sonde, e quelle della tua installazione di OneUptime, risolvono anche gli indirizzi privati.

| Variabile                           | Cosa fa                                                             | Predefinito |
| ----------------------------------- | ------------------------------------------------------------------- | ----------- |
| PROBE_FLOW_NAME_LOOKUP_ENABLED      | Imposta `false` per non risolvere più nel DNS gli indirizzi dei flussi | true |
| PROBE_FLOW_NAME_LOOKUPS_PER_MINUTE  | Indirizzi risolti al minuto; `0` ferma le risoluzioni               | 300         |
| PROBE_FLOW_NAME_DNS_SERVERS         | Server DNS da interrogare al posto del resolver dell'host, come `10.0.0.53, 10.0.0.54:5353` | nessuno |

## Leggere i numeri

- **Campionamento.** Un dispositivo che campiona - sFlow lo fa sempre, NetFlow o IPFIX possono farlo - riporta un pacchetto ogni N. La sonda moltiplica i conteggi per N, quindi la pagina mostra stime, e lo dice sotto i quattro numeri. Sono precise per molto traffico e approssimative per pochi pacchetti.
- **Contato due volte.** Il traffico che attraversa due dispositivi esportatori viene riportato da entrambi. La pagina di un dispositivo lo conta una volta; la pagina di un sito o della rete lo conta una volta per ogni dispositivo che lo ha riportato.
- **Applicazioni.** Un'applicazione è il protocollo e la porta di servizio, con il nome del servizio che di solito si trova su quella porta. Non è un'ispezione approfondita dei pacchetti: HTTPS sulla porta 9443 appare come porta TCP 9443. La porta effimera del client viene tralasciata, quindi mille connessioni di browser verso un server sono un'unica applicazione.
- **Picco** è la velocità del tratto più attivo del grafico, quindi un intervallo più breve, con tratti più brevi, mostra un picco più netto. **Media** sono i byte sull'intero intervallo.
- **Tempo.** Un flusso conta nel tratto in cui è iniziato. Un download lungo viene riportato come più flussi, uno per ogni minuto in cui dura: per questo il timeout attivo dei dispositivi dovrebbe essere di 60 secondi.
- **I minuti più recenti di Meraki.** Meraki riporta l'uso degli uplink qualche minuto dopo, e applicazioni, destinazioni e client ogni due ore. Un grafico finisce alla finestra letta più recente, la pagina dice fin dove arriva, e **Media** è di quel tratto: i minuti non ancora riportati non contano come silenzio. Un intervallo breve può cadere tra due letture delle applicazioni: le liste dicono allora a quando risalgono le più recenti.

## Cosa non è incluso

- **Avvisi sui flussi.** Non esiste ancora un monitor basato sui flussi. Per ricevere un avviso su un collegamento carico, usa gli avvisi di utilizzo delle interfacce del [monitor dei dispositivi di rete](/docs/monitor/network-device-monitor), che leggono SNMP.
- **Nomi delle applicazioni oltre la porta.** Non c'è ispezione approfondita dei pacchetti, e i nomi delle applicazioni Cisco NBAR non vengono letti.
- **Le conversazioni e i pacchetti dall'API della dashboard di Meraki.** Dice ciò che ogni rete ha raggiunto, non quale client vi ha parlato, e non conta pacchetti né errori su un uplink: invia anche NetFlow dalle appliance MX per vederli.
- **Rilevamento delle anomalie** nel traffico.
- **Nomi delle interfacce dai record di flusso.** Nomi e velocità delle interfacce vengono dalla scansione SNMP del dispositivo; un dispositivo non scansionato mostra i numeri delle interfacce.

## Risoluzione dei problemi

Se la pagina Traffico mostra ancora i passaggi di configurazione:

- **La sonda riceve qualcosa?** La pagina Traffico della rete elenca in **Mittenti di flussi** ogni indirizzo che ha inviato flussi nell'ultima ora. Se il dispositivo compare lì come **Non ancora un dispositivo**, invia da un indirizzo che non è il suo hostname: aggiungi quell'indirizzo ai suoi **Altri indirizzi**.
- **Firewall e Docker.** Consenti UDP 2055, 4739 e 6343 dal dispositivo alla sonda, e pubblica le porte se la sonda gira in Docker.
- **Il log della sonda.** Una volta al minuto la sonda registra ciò che non è riuscita a leggere: datagrammi in un formato non supportato (NetFlow v1, v6, v7 o v8, o sFlow precedente alla versione 5), datagrammi malformati, dati in attesa di un template e datagrammi scartati oltre `PROBE_NETFLOW_RATE_LIMIT_PER_MINUTE`.
- **Template.** NetFlow v9 e IPFIX inviano la struttura dei loro record come template. La sonda trattiene fino a 10 minuti i dati che arrivano prima del loro template; imposta il dispositivo perché invii i template ogni 60 secondi, così la pagina si riempie entro un minuto.
- **Una sonda globale.** Un dispositivo interrogato da una sonda globale non può inviarle flussi da una rete privata. Esegui una sonda personalizzata nella rete del dispositivo e sceglila nelle impostazioni del dispositivo.

Se un indirizzo non mostra alcun nome:

- **Dagliene uno.** Fai clic sull'indirizzo, poi su **Dai un nome a questo indirizzo** nella scheda sopra i numeri.
- **I suoi nomi DNS.** Il record A o AAAA del nome deve puntare all'indirizzo; un record inverso da solo non basta. Un nome aggiunto al DNS dà il nome ai flussi che arrivano dopo.
- **Il resolver della sonda.** Se l'host della sonda non vede il tuo DNS interno, imposta `PROBE_FLOW_NAME_DNS_SERVERS` su un server DNS che contiene le tue zone inverse.

Se una connessione Meraki dice che non riesce a leggere:

- **La chiave viene rifiutata.** Copiala di nuovo dalla dashboard di Meraki e controlla la **Regione della dashboard**: una chiave legge solo la dashboard in cui è stata creata. Incolla la nuova chiave con **Aggiorna la chiave API** sulla connessione.
- **La chiave non può leggere l'organizzazione.** Attiva l'accesso API per l'organizzazione in **Organization** > **API & Webhooks**, oppure usa la chiave di uno dei suoi amministratori.
- **Nessuna applicazione su alcune reti.** La loro analisi del traffico è disattivata: attivala in **Network-wide** > **General** > **Traffic analysis**.
- **Meraki ha chiesto a OneUptime di rallentare.** Altre applicazioni stanno usando il budget API dell'organizzazione. OneUptime legge più lentamente e prosegue.
- **Questo OneUptime non raggiunge l'API.** Consenti HTTPS (porta 443) dai server di OneUptime verso `api.meraki.com`, o l'host API della tua regione.
