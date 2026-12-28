# Handleidingen per netwerkleverancier (Sophos, Extreme, Cambium)

Hoe je drie veelvoorkomende omgevingen van begin tot eind monitort met OneUptime: een Sophos Firewall (XGS, SFOS) met zijn IPsec-tunnels, WAN-verbindingen en SD-WAN; Extreme Networks-switches (EXOS / Switch Engine en Fabric Engine / VOSS) met hun fabric; en Cambium Networks cnMatrix-switches en Enterprise Wi-Fi-access points, tot op het kanaal en zendvermogen van elke radio. Ze behandelen ook SAN-switches, Brocade Fabric OS en Cisco MDS 9000, tot op de fouten van elke Fibre Channel-poort.

:::cards
- [Sophos Firewall](#sophos-firewall-xgs-sfos): Tunnels, WAN-verbindingen, gateways en SD-WAN.
- [Extreme Networks](#extreme-networks-exos-switch-engine-en-fabric-engine-voss): Switches, de fabric en de hardware ervan.
- [Cambium Networks](#cambium-networks-enterprise-wi-fi-en-cnmatrix): Access points tot op elke radio, en cnMatrix-switches.
- [Brocade Fabric OS](#brocade-fabric-os): Fibre Channel-poorten, optieken, sensoren en fabric-gebeurtenissen.
- [Cisco MDS 9000](#cisco-mds-9000): Fibre Channel-interfaces, VSAN's, slow drain en port-monitoralarmen.
:::

## Hoe het werkt

Elke handleiding gebruikt dezelfde onderdelen:

```mermaid title="De onderdelen die elke leveranciershandleiding gebruikt"
flowchart TB
    Device["Firewall, switch of<br/>access point"]
    Probe["Sonde"]
    Snmp["Leverancierssjabloon:<br/>gezondheids-OID's en SNMP-tabellen"]
    Syslog["Syslog: logboekpipeline,<br/>logs-monitors, opnameregels"]
    Monitor["Netwerkapparaat-monitor<br/>met de aanbevolen waarschuwingen"]
    Incident["Incidenten en waarschuwingen"]
    Device -->|"SNMP"| Probe
    Device -->|"Syslog en traps"| Probe
    Probe --> Snmp
    Probe --> Syslog
    Snmp --> Monitor
    Monitor --> Incident
    Syslog --> Incident
```

- Een [netwerkapparaat](/docs/monitor/network-device-monitor) per kast, gepolld door een sonde die het kan bereiken, met een leverancierssjabloon dat de juiste gezondheids-OID's en [SNMP-tabellen](/docs/monitor/network-device-monitor#snmp-tabellen) meebrengt.
- Een netwerkapparaat-monitor per apparaat voor de waarschuwingen. Maak hem vanaf de pagina van het apparaat zodat de [aanbevolen waarschuwingen](/docs/monitor/network-device-monitor#aanbevolen-waarschuwingspakket), inclusief één waarschuwing per rij voor elke tabel die weet hoe gezond eruitziet, voor je worden ingevuld. Voor een vloot houdt een [waarschuwingsbeleid](/docs/monitor/network-device-monitor#waarschuwingsbeleid) er een bij op elk apparaat.
- Voor wat een leverancier alleen in zijn logs meldt: syslog naar de sonde, die OneUptime zelf als [netwerkgebeurtenissen](/docs/monitor/network-events) leest, [logs-monitors met Group By](/docs/monitor/logs-monitor#waarschuwingen-per-groep-group-by) om één keer per tunnel of gateway te waarschuwen, en [opnameregels voor logboeken](/docs/telemetry/log-recording-rules) om de getallen in die logs in grafieken te zetten.

## Sophos Firewall (XGS / SFOS)

| Wat je wilt zien | Waar het vandaan komt |
| --- | --- |
| Gezondheid van de firewall: geheugen, schijf, swap, HA-toestand, IPsec-dienst, CPU per kern | SNMP, met het leverancierssjabloon **Sophos Firewall (SFOS / XGS)** |
| De status van elke IPsec-tunnel, op naam | De SNMP-tabel `ipsec_tunnels` (SFOS v20 en later) |
| De status, doorvoer, benutting en fouten van elke WAN-verbinding | De interfacewalk van de WAN-poorten |
| De latentie, het pakketverlies en de jitter van elke WAN-verbinding | Ping-monitors en apparaatpolls vanaf OneUptime-sondes |
| Gateway bereikbaar en onbereikbaar, SD-WAN-SLA gehaald of niet, wijzigingen in SD-WAN-routes | De syslog van de firewall |
| SD-WAN-latentie, -jitter en -pakketverlies per gateway, als grafieken | Opnameregels voor logboeken over de SD-WAN-SLA-logs |

Sophos meldt de gezondheid van gateways of SD-WAN niet via SNMP, in geen enkele SFOS-versie: die bestaat alleen in de logs van de firewall, en in de waarschuwingen van Sophos Central, en daarom gaan de laatste drie rijen via syslog.

### De firewall registreren

:::steps
1. Zet op de firewall SNMP aan onder **Administration → SNMP**: voeg een SNMPv3-gebruiker toe, of een v2c-community, en sta het adres van de sonde toe om hem te bevragen.
2. Ga in OneUptime naar **Netwerk → Apparaten** en klik op **Apparaat toevoegen**. Typ het beheeradres van de firewall, kies een sonde die hem kan bereiken, en voeg de SNMP-inloggegevens toe onder **SNMP**.
3. Pas op de pagina **Instellingen** van het apparaat, onder **Polling & Data Collection**, het sjabloon **Sophos Firewall (SFOS / XGS)** toe vanuit **Vendor Health Template** en voeg de tabellen ervan toe vanuit **Add a Vendor's Tables**. Of zet **Auto-Apply Vendor Health Template** aan, en de eerste poll doet beide.
:::

Na de volgende poll somt de pagina **SNMP-tabellen** van het apparaat elke IPsec-verbinding op met haar status (active, inactive, partially active), en de CPU-kernen. SFOS nummert zijn kernen vanaf 196608, en daarom komt de CPU uit een tabel in plaats van uit één `hrProcessorLoad.1`.

### Waarschuwen op elke IPsec-tunnel

Klik op de pagina van het apparaat op **Monitor maken**. De aanbevolen waarschuwingen bevatten **IPsec Tunnels: row unhealthy**, een criterium **SNMP-tabelrij is ongezond** op de tabel `ipsec_tunnels` met Row `*`: het opent één incident per tunnel die niet actief is, genoemd naar de tunnel, en lost elk op als zijn tunnel terugkomt.

Bij een tunnel die Sophos als actief meldt, zijn alleen de security associations opgebouwd. Om te bewijzen dat er verkeer doorheen gaat, voeg je een [Ping-monitor](/docs/monitor/ping-monitor) toe vanaf een sonde op de ene locatie naar een host aan de andere kant van elke tunnel, en teken je de tunnel als locatieverbinding onder **Netwerk → Topologie → Locatiekoppelingen** tussen de twee [locaties](/docs/monitor/network-sites), gekoppeld aan die monitor: de verbinding op de kaart neemt dan de kleur van de monitor over.

### WAN-verbindingen

- **Poortgezondheid.** De interfacewalk meet al de status, bits in en uit, benutting en fouten van elke WAN-poort. Op de monitor van de firewall waarschuwt een criterium **SNMP-interface is uitgevallen** of **SNMP-interfacegebruik (in %)** met **Interface** ingesteld op de naam van de WAN-poort, of `*` voor elke poort, per verbinding.
- **Kwaliteit van het pad.** De latentie, het pakketverlies en de jitter van elke verbinding worden van buiten de firewall gemeten: een Ping-monitor vanaf de cloudsondes van OneUptime naar het openbare adres van elke WAN-verbinding, en een Ping-monitor vanaf een sonde op de locatie naar de gateway van elke provider. Criteria voor pakketverlies en jitter op die monitors waarschuwen per verbinding, en **Netwerk → Topologie → Latentiematrix** toont in één oogopslag elke sonde tegen elke monitor.
- **Verkeer.** SFOS exporteert NetFlow v5. Stuur het naar de sonde op UDP 2055, waar de flowcollector van de sonde standaard luistert, en de pagina **Verkeer** van het apparaat laat zien wie met wie praat over elke WAN-verbinding; [Netwerkverkeer](/docs/monitor/network-traffic) heeft de details.

### Gateways en SD-WAN uit syslog

:::steps
1. De syslog-ontvanger van de sonde staat standaard aan. Hij luistert op poort 5140, via UDP en TCP (`PROBE_SYSLOG_RECEIVER_PORT` verandert dat); publiceer de poort als de sonde in Docker draait. Berichten worden gekoppeld aan het netwerkapparaat waarvan de hostnaam, of een van de **Overige adressen**, het adres van de afzender is, en verschijnen op de pagina's **Gebeurtenissen** en **Logboeken** van het apparaat.
2. Voeg op de firewall, onder **System services → Log settings**, een syslog-server toe die naar de sonde en die poort wijst, en vink de logtypen **Event** voor IPsec en gateways en het logtype **SD-WAN** aan: de SLA-logs blijven uit tot dat is aangevinkt.
3. Er valt niets te parsen. OneUptime leest de `key=value`-velden van de firewall als `sophos.*`-attributen, en haalt er tunnels, gateways, SD-WAN-SLA-wijzigingen, failovers en aanmeldingen uit als [netwerkgebeurtenissen](/docs/monitor/network-events). Open een log op de pagina **Logboeken** van het apparaat om de exacte attribuutnamen te zien die jouw SFOS-versie oplevert.
4. Klik op de pagina **Gebeurtenissen** van het apparaat op **Waarschuwing maken** en kies een waarschuwing. Die opent een ingevulde [logs-monitor](/docs/monitor/logs-monitor), met **Groeperen op attributen** zodat elke tunnel of gateway op zichzelf waarschuwt, en **Opgelost door attributen** zodat elke waarschuwing sluit wanneer de firewall meldt dat het weer werkt. De rijen hieronder zijn de drie om mee te beginnen.
5. Zet de SD-WAN-kwaliteit in grafieken: met SD-WAN-logging aan schrijft de firewall een SLA-samenvatting per profiel en gateway (`latency`, `jitter`, `packet_loss`). Maak onder **Logboeken → Instellingen → Opnameregels** één regel per getal, zoals het gemiddelde van `sophos.latency` gegroepeerd op `sophos.gw_name` en `sophos.profile_name`, en zet de resultaten daarna in grafieken, of waarschuw erop met een [metriekenmonitor](/docs/monitor/metrics-monitor) die op gateway groepeert. [Opnameregels voor logboeken](/docs/telemetry/log-recording-rules) loopt dit voorbeeld door.
:::

| Waarschuwing | Gebeurtenis die wordt geteld | Eén waarschuwing per | Gesloten door |
| --- | --- | --- | --- |
| Een VPN-tunnel valt uit | `vpn.tunnel_down` | `vpn.tunnel.name` | `vpn.tunnel_up` |
| Een WAN-link valt uit | `gateway.down` | `network.gateway.name` | `gateway.up` |
| SD-WAN-link onder zijn SLA | `sdwan.sla_not_met` | `network.gateway.name` | `sdwan.sla_met` |

De eerste twee staan in de lijst van **Waarschuwing maken**; voor de derde open je een van de gebeurtenissen ervan en klik je op **Waarschuwing maken voor deze gebeurtenis**. De syslog-gebeurtenissen vullen de SNMP-tabel aan: ze komen binnen op het moment dat een tunnel wegvalt, terwijl de tabel ook een tunnel vangt die nooit is opgekomen.

### Traps

Elke Sophos-melding is dezelfde trap, `sfosNotification` (`1.3.6.1.4.1.2604.5.1.8.1.1`), met de gebeurtenis als tekst in `sfosTrapMessage` (`1.3.6.1.4.1.2604.5.1.8.1.2`). Om op één soort gebeurtenis te waarschuwen, combineer je **SNMP-trap ontvangen (trap-OID)** Gelijk aan `1.3.6.1.4.1.2604.5.1.8.1.1` met **Varbindwaarde van SNMP-trap** op die varbind, Bevat `IPSec` bijvoorbeeld. Zet de trapbestemming van de firewall op SNMP v2c, of op SNMPv3 met de gebruiker waarmee OneUptime de firewall pollt: de trapontvanger van de sonde neemt v1-, v2c- en v3-traps aan.

## Extreme Networks (EXOS / Switch Engine en Fabric Engine / VOSS)

| Wat je wilt zien | Waar het vandaan komt |
| --- | --- |
| EXOS: CPU, temperatuur en het alarm ervan, voedingstoestand, voedingen, ventilatoren, geheugen per slot, stackleden | Het sjabloon **Extreme Networks EXOS / Switch Engine** |
| Fabric Engine: CPU en geheugen per slot, temperatuursensoren, ventilatoren, voedingen, vIST-sessie, aantal I-SID's | Het sjabloon **Extreme Networks Fabric Engine / VOSS** |
| Elke Fabric Connect-adjacency (IS-IS), genoemd naar de buur | De tabel `isis_adjacencies` van het Fabric Engine-sjabloon |
| Poorten, LLDP-buren, de netwerkkaart | De interfacewalk, op allebei |

### Welk sjabloon

Fabric Engine op de universele hardware van Extreme (de series 5000 en 7000) meldt hetzelfde enterprisenummer als EXOS: alleen zijn systeembeschrijving (`7520-48Y-8C-FabricEngine (9.0.4.0)`) zegt welk besturingssysteem draait. OneUptime leest beide, dus automatisch toepassen en de suggestie op de apparaatpagina kiezen het juiste sjabloon, en oudere VSP-switches melden de Avaya/Nortel-tak en worden direct als Fabric Engine herkend.

### Waarschuwingen voor fabric en hardware

De aanbevolen waarschuwingen op een Fabric Engine-switch bevatten **Fabric Adjacencies (IS-IS): row unhealthy**, een incident per buur waarvan de adjacency niet actief is. Fabric Engine stuurt ook een trap als een adjacency verandert, `rcnIsisPlsbAdjStateTrap` (`1.3.6.1.4.1.2272.1.21.0.281`), en een criterium **SNMP-trap ontvangen (trap-OID)** daarop waarschuwt binnen seconden, vóór de volgende poll.

Voedingen, ventilatoren, temperatuursensoren en stackleden zijn tabellen die hun gezonde waarden declareren, dus elk krijgt een waarschuwing per rij in de aanbevolen waarschuwingen.

### Flows en wifi

EXOS en Fabric Engine exporteren flows als sFlow en IPFIX. Stuur sFlow naar de sonde op UDP 6343, of IPFIX op UDP 4739, en de pagina **Verkeer** van het apparaat toont het verkeer; zie [Netwerkverkeer](/docs/monitor/network-traffic).

IQ Engine-access points (HiveOS) en ExtremeCloud IQ Controller hebben eigen leverancierssjablonen, die de pagina **Wi-Fi** van het apparaat vullen. [Ondersteunde wifi-leveranciers](/docs/monitor/network-device-monitor#ondersteunde-wifi-leveranciers) behandelt ze, samen met Ubiquiti UniFi, HPE Aruba, TP-Link Omada en Juniper Mist.

## Cambium Networks (Enterprise Wi-Fi en cnMatrix)

### Access points

:::steps
1. Zet SNMP aan op de access points. In cnMaestro wordt SNMP per AP-groep ingesteld: **Configuration → Wi-Fi Profiles → AP Groups → Management → SNMP**. Zet het aan met een v2c-leescommunity of een SNMPv3-gebruiker.
2. Voeg elk access point toe met zijn beheeradres en die inloggegevens, en pas het sjabloon **Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH)** toe, of zet automatisch toepassen aan.
3. Open de pagina **Wi-Fi** van het apparaat. Die toont hoeveel radio's aan staan, de clients en SSID's, dan van elke radio de band, het kanaal, de frequentie, de kanaalbreedte, het zendvermogen, de clients, de ruisvloer en de airtime, en elke SSID met zijn clients. De frequentie wordt afgeleid uit de band en het kanaal; het access point meldt haar niet.
:::

Nuttige waarschuwingen, allemaal op de tabel `wifi_radios` met Row `*`, zodat elke radio op zichzelf waarschuwt:

| Waarschuwing | Criterium |
| --- | --- |
| Een radio uitgezet | **SNMP-tabelrij is ongezond**, onderdeel van de aanbevolen waarschuwingen |
| Zendvermogen gewijzigd | **SNMP-tabelwaarde**, kolom TX Power, Niet gelijk aan je geplande vermogen |
| Een drukke radio | **SNMP-tabelwaarde**, kolom Clients, Groter dan je limiet |
| Een kanaal met veel ruis | **SNMP-tabelwaarde**, kolom Noise Floor, Groter dan `-80` |

Elke numerieke radiowaarde is ook een metriek (`oneuptime.monitor.snmp.table.value`, één reeks per radio en kolom), dus kanaal, vermogen en clients kunnen in de loop van de tijd op een dashboard in grafieken worden gezet; een kanaal dat steeds verandert, is DFS aan het werk.

Cambium meldt het totale aantal clients pas vanaf firmware 6.5.3; eerdere firmware geeft 0 terug.

### cnMatrix-switches

Het sjabloon **Cambium Networks cnMatrix** verzamelt CPU, RAM, flash, temperatuur en voedingsspanning, en als tabellen de ventilatoren, de redundante voeding en het PoE-verbruik van elke poort. Poorten en LLDP-buren komen uit de interfacewalk, zoals bij elke switch.

### cnMaestro-alarmen

cnMaestro kan zijn alarmen, zoals een access point dat offline gaat, naar een HTTPS-webhook sturen. Richt die op een [monitor voor inkomende verzoeken](/docs/monitor/incoming-request-monitor) om die alarmen in OneUptime-incidenten te veranderen naast de SNMP-gegevens.

## Brocade Fabric OS

| Wat je wilt zien | Waar het vandaan komt |
| --- | --- |
| Switchstatus, firmware, CPU en geheugen | SNMP, met de leveranciersjabloon **Brocade Fabric OS (SAN switches)** |
| De status van de switch, zijn sensoren en zijn vervangbare onderdelen (FRU's), rij voor rij | De tabellen `switch_status`, `sensors` en `frus` van de sjabloon |
| Het type van elke Fibre Channel-poort, waarom een uitgevallen poort uitgevallen is, en zijn fouten, verworpen frames en creditwachttijden per seconde | SW-MIB en FCMGMT-MIB, op de pagina **Interfaces** van het apparaat |
| Het ontvangen en uitgezonden vermogen, de temperatuur, de spanning en de biasstroom van elke optiek | FA-EXT-MIB, op de kaart **Transceivers** |
| Een uitgevallen inter-switch-link, een gesplitste of opnieuw geconfigureerde fabric, een zoningwijziging, een MAPS-waarschuwing, een gewijzigde FRU | SNMPv3-traps |

Elke switch en director met Fabric OS meldt een systeemobject-ID onder `1.3.6.1.4.1.1588.2.1.1`, dus de sjabloon geldt voor allemaal en voor niets anders van Brocade: VDX- en SLX-switches houden hun sjabloon.

### SNMP instellen op Fabric OS

:::steps
1. Voeg een SNMPv3-gebruiker toe met authenticatie en versleuteling, SHA en AES: `snmpconfig --set snmpv3` vraagt naar de gebruiker, zijn protocollen en zijn wachtzinnen.
2. Zet de FA-MIB aan met `snmpconfig --set mibCapability`. Die bevat de 64-bits fouttellers van elke poort en zijn optiek; zonder die meldt een poort alleen zijn CRC-fouten, coderingsfouten, verworpen class 3-frames en creditwachttijden, als 32-bits tellers.
3. Voeg in OneUptime de switch toe met zijn beheeradres en die gebruiker. Met **Auto-Apply Vendor Health Template** aan past de eerste poll de sjabloon **Brocade Fabric OS (SAN switches)** toe; anders past u die toe via **Vendor Health Template** op de pagina **Instellingen** van het apparaat.
:::

De pagina **Interfaces** van het apparaat markeert dan elke Fibre Channel-poort met zijn type, zoals E-Port of F-Port, en zegt waarom een uitgevallen poort uitgevallen is, zoals `switchshow` het zegt: No light, No module, Disabled. Haar kaart **Fibre Channel-poorten** toont per seconde de fouten, verworpen frames en credittellers van elke poort.

De CRC-fouten, ongeldige transmissiewoorden, verbindingsstoringen en het verlies van synchronisatie en van signaal van een poort zijn zijn fouten: **SNMP-interfacefouten (per seconde)** waarschuwt erop, en de aanbevolen waarschuwingen bevatten **Fibre Channel port errors**, boven één fout per tien seconden. Verworpen frames en creditwachttijden zijn geen fouten; waarschuw op een daarvan met **SNMP Fibre Channel-teller (per seconde)**.

### Virtual Fabrics

Een chassis met Virtual Fabrics antwoordt voor elke logische switch in een eigen SNMPv3-context: `VF:` en de fabric-ID van de logische switch. Voeg per logische switch een apparaat toe, allemaal op het beheeradres van het chassis, en stel voor elk de **SNMP v3-context** in (`VF:128`, `VF:20`); een apparaat zonder context leest de standaard logische switch.

### Brocade-traps

Fabric OS verstuurt zijn traps via SNMPv3. Voeg met `snmpconfig --set snmpv3` de sonde toe als trapontvanger voor de gebruiker waarmee OneUptime pollt, op UDP-poort 162: de sonde neemt de SNMPv3-traps aan van de gebruikers van de apparaten die hij pollt (zie [SNMPv3-traps en informs](/docs/monitor/network-device-monitor#snmpv3-traps-en-informs)), en de traps van elke logische switch noemen zijn context, zodat ze alleen op zijn apparaat afgaan. Een upgrade van Fabric OS kan afzonderlijke traps weer uitzetten: controleer ze na een upgrade met `snmpconfig --show mibCapability`, en zet er een weer aan met `snmpconfig --enable mibCapability -mib_name SW-MIB -trap_name swFCPortScn`.

De aanbevolen waarschuwingen op een Brocade-switch bevatten er een voor elke fabric-gebeurtenis die ertoe doet: **Inter-switch link down** (een E-Port die offline gaat), **Fabric segmented**, **Fabric reconfigured**, **Zone configuration changed**, **MAPS alert** en **Field-replaceable unit changed**.

## Cisco MDS 9000

| Wat je wilt zien | Waar het vandaan komt |
| --- | --- |
| CPU en geheugen | SNMP, met de leveranciersjabloon **Cisco MDS 9000 (SAN switches)** |
| Voedingen, modules en ventilatorladen, rij voor rij | De tabellen `power_supplies`, `modules` en `fan_trays` van de sjabloon |
| Elk VSAN, met zijn status | De tabel `vsans` van de sjabloon |
| Het type van elke fc-interface, waarom een uitgevallen interface uitgevallen is, en haar fouten, verworpen frames, creditverlies en creditwachttijden per seconde | CISCO-FC-FE-MIB, op de pagina **Interfaces** van het apparaat |
| De meetwaarden en alarmdrempels van elke optiek | CISCO-ENTITY-SENSOR-MIB, op de kaart **Transceivers** |
| Port-monitoralarmen, uitgevallen links, wijzigingen in zones, VSAN's, fabric en FRU's | Traps |

Een MDS deelt het enterprisenummer van Cisco met elk ander Cisco-apparaat, dus OneUptime herkent het aan zijn model, of aan een systeembeschrijving die begint met `Cisco NX-OS(tm) m9`: IOS-, IOS-XE- en Nexus-switches houden hun Cisco-sjabloon.

### SNMP instellen op NX-OS

:::steps
1. Voeg een SNMPv3-gebruiker met alleen leesrechten toe: `snmp-server user oneuptime network-operator auth sha <auth-passphrase> priv aes-128 <priv-passphrase>`. De rol `network-operator` leest en kan niets wijzigen.
2. Stuur traps als die gebruiker naar de sonde: `snmp-server host <probe-address> traps version 3 priv oneuptime`.
3. Zet de traps aan die standaard uit staan: `snmp-server enable traps zone`, `snmp-server enable traps vsan`, `snmp-server enable traps fcdomain`, `snmp-server enable traps fspf` en, voor de optieken, `snmp-server enable traps link cisco-xcvr-mon-status-chg`.
4. Voeg in OneUptime de switch toe met zijn beheeradres en die gebruiker: de sjabloon **Cisco MDS 9000 (SAN switches)** wordt op dezelfde manier toegepast.
:::

De aanbevolen waarschuwingen op een MDS bevatten **Credit loss (slow drain)** en **Timeout discards (slow drain)**, eenmaal per interface: een host of een array die geen buffercredit meer teruggeeft, vertraagt elke stroom erachter, en deze tellers laten het als eerste zien.

### Port-monitoralarmen

Een port-monitorbeleid van een MDS geeft een RMON-alarm wanneer een teller van een poort zijn drempel overschrijdt. De aanbevolen waarschuwingen bevatten **Port monitor alarm**, waarvan de waarschuwing de teller en de interface noemt, zoals "Port monitor: Credit loss rising on fc1/5". Een beleid dat op slow drain let:

```text
port-monitor name slow-drain
  logical-type edge
  counter credit-loss-reco poll-interval 1 delta rising-threshold 1 event 4 falling-threshold 0 event 4
  counter timeout-discards poll-interval 60 delta rising-threshold 200 event 4 falling-threshold 10 event 4
port-monitor activate slow-drain
```

## Problemen oplossen

:::details De tabel IPsec Tunnels heeft geen status
De tunnelstatus vereist SFOS v20 of later. Controleer ook of de SNMP-view van je inloggegevens de enterprise-boom van Sophos (`1.3.6.1.4.1.2604`) bevat: een beperkte v3-gebruiker ziet vaak alleen de systeemgroep en IF-MIB.
:::

:::details Er komt geen syslog van de firewall binnen
De sonde luistert naar syslog op poort 5140, via UDP en TCP, tenzij hij is gestart met `PROBE_SYSLOG_RECEIVER_ENABLED=false`: publiceer die poort, of je `PROBE_SYSLOG_RECEIVER_PORT`, als de sonde in Docker draait. Berichten worden op het adres van de afzender aan een apparaat gekoppeld, dus de hostnaam van de firewall in OneUptime, of een van zijn **Overige adressen**, moet het adres zijn waarvandaan hij syslog stuurt; tot die tijd staan ze op de pagina **Gebeurtenissen** van het netwerk als **Nog geen apparaat**.
:::

:::details Een Fabric Engine-switch kreeg het EXOS-sjabloon
Het sjabloon wordt gekozen op basis van de systeembeschrijving van de switch. Controleer of het overzicht van het apparaat een beschrijving toont die Fabric Engine noemt (zoals `7520-48Y-8C-FabricEngine (9.0.4.0)`); als dat zo is, verwijder dan de OID's en tabellen van EXOS en pas **Extreme Networks Fabric Engine / VOSS** toe vanuit **Vendor Health Template**.
:::

:::details Cambium-access points melden 0 clients
Het totale aantal clients vereist firmware 6.5.3 of later. Op oudere firmware melden de radio's nog steeds hun kanaal, vermogen en ruisvloer.
:::

## Volgende stappen

:::cards
- [Netwerkapparaat-monitor](/docs/monitor/network-device-monitor): Alles wat een apparaat verzamelt, en elk criterium waarop het kan waarschuwen.
- [Netwerkgebeurtenissen](/docs/monitor/network-events): Wat de syslog van elke leverancier zegt, als gebeurtenissen en waarschuwingen.
- [Logboekpipelines](/docs/telemetry/log-pipelines): Firewall-logs in attributen opsplitsen.
- [Logs-monitor](/docs/monitor/logs-monitor): Eén keer per tunnel of gateway waarschuwen.
:::
