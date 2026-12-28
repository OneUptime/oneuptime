# Poort-monitor

Een poortmonitor controleert of een host TCP-verbindingen op een poort accepteert, en meet hoe lang het verbinden duurt. Gebruik hem voor diensten die geen HTTP spreken, of waarvan u de HTTP niet wilt controleren: databases, mailservers, SSH, message brokers en dergelijke.

:::cards
- [De monitor maken](#een-poortmonitor-maken): Zes stappen in het dashboard.
- [Verbindingstijden](#verbindingstijden): Wat de DNS-, TCP- en totale tijden meten.
- [Bewakingscriteria](#bewakingscriteria): Bereikbaarheid en verbindingstijden.
- [Problemen oplossen](#problemen-oplossen): Wanneer de dienst draait maar de monitor offline meldt.
:::

## Hoe het werkt

Bij elke controle zoekt een sonde de hostnaam op, als u er een opgaf, en opent een TCP-verbinding naar de poort. De poort is online zodra de verbinding wordt geaccepteerd; de sonde sluit haar dan zonder iets te versturen. Een verbinding die wordt geweigerd of een time-out bereikt, wordt opnieuw geprobeerd, tot het aantal nieuwe pogingen dat u toestaat. Daarna haalt OneUptime het resultaat door de criteria van de monitor.

```mermaid title="Wat een poortcontrole meet"
sequenceDiagram
    participant P as Sonde
    participant D as DNS
    participant H as Host
    P->>D: De hostnaam opzoeken
    D-->>P: Adressen
    P->>H: Een TCP-verbinding naar de poort openen
    H-->>P: Verbinding geaccepteerd
    Note over P,H: De totale verbindingstijd is het opzoeken plus het verbinden
```

De sonde opent alleen TCP-verbindingen: een dienst die alleen op UDP luistert, zoals een SNMP-agent, kan niet met een poortmonitor worden gecontroleerd.

Een directoryserver die hangt, neemt nog steeds verbindingen aan. Voor Active Directory, OpenLDAP en andere directory's kan de monitor ook [een LDAP-antwoord vereisen](#directoryservers).

Wanneer een controle mislukt, traceert de sonde ook de route naar de host en zoekt zijn naam op, en voegt wat ze vond aan het resultaat toe als **Netwerkpad op het moment van de storing**, zodat u ziet waar de route brak. Een sonde die haar eigen netwerkverbinding kwijt is, meldt geen resultaat, en kan uw dienst dus niet als offline markeren.

## Voordat u begint

- **Een rol die monitoren mag maken**: Projecteigenaar, Projectbeheerder, Projectlid, Monitorbeheerder of Monitorlid, of een aangepaste rol met de machtiging Create Monitor.
- **Een sonde die de poort kan bereiken.** De standaardsondes van uw project worden voor elke nieuwe monitor gekozen. Staat er een firewall voor de dienst, sta dan de [IP-adressen van de sondes van OneUptime Cloud](/docs/configuration/ip-addresses) toe om met de poort te verbinden. Een dienst in een privénetwerk, zoals een database, heeft een [aangepaste sonde](/docs/probe/custom-probe) in dat netwerk nodig.

## Een poortmonitor maken

:::steps
### Een nieuwe monitor beginnen

Ga naar **Monitoren** en klik op **Monitor maken**. Kies onder **Monitortype** het type **Poort**.

### De host en de poort invullen

Vul onder **Hostnaam of IP-adres** de host in waarop de poort zit, zoals `db.example.com` of `10.0.0.12`. Vul onder **Poort** het poortnummer in, zoals `5432`.

### Hem een naam geven

De **Naam** wordt ingevuld met wat u invulde, zoals `db.example.com:5432`. Houd die of vul uw eigen naam in, zoals `Orders database`, en klik dan op **Volgende**.

### Hem testen

Klik op **Monitor testen**: de test begint op een sonde die de monitor controleert. Kies desgewenst een andere onder **Selecteer sonde** en klik dan op **Test uitvoeren**. **Testresultaat van monitor** toont of de verbinding openging, en hoe lang elk deel duurde. Het zegt ook aan welk criterium het antwoord voldoet en wat er zou volgen: de status, het incident of de waarschuwing, en wie bericht krijgt.

### De criteria nakijken

**Criteria** begint met de [standaardcriteria](#standaardcriteria): offline wanneer de poort geen verbinding accepteert, online wanneer hij er een accepteert. Wijzig ze indien nodig en klik dan op **Volgende**.

### Sondes kiezen en maken

Houd of wijzig de **Sondes** en het **Bewakingsinterval** (het begint bij **Elke 5 minuten**) en klik dan op **Monitor maken**. De pagina van de monitor opent.
:::

## Configuratieopties

| Veld | Standaard | Wat u invult |
| --- | --- | --- |
| **Hostnaam of IP-adres** | Geen | De host, zoals `example.com`, `192.168.1.1` of `2001:db8::1`. Vul alleen de host in, zonder `http://`. |
| **Poort** | Geen | De TCP-poort waarmee verbonden wordt, van `1` tot `65535`. |
| **Een LDAP-antwoord vereisen** | Uit | Of de [directory achter de poort](#directoryservers) moet antwoorden. Wordt getoond bij de poorten `389`, `636`, `3268` en `3269`. |
| **Aanvraagtime-out (seconden)** (onder **Meer velden**) | `60` | Hoe lang één poging mag duren, het DNS-opzoeken en de TCP-verbinding samen. Het maximum is 60 seconden. |
| **Nieuwe pogingen bij mislukking** (onder **Meer velden**) | Standaard van de sonde, meestal `3` | Hoe vaak een mislukte poging opnieuw wordt geprobeerd. Het maximum is 3. |

**Nieuwe pogingen bij mislukking** telt de nieuwe pogingen _na_ de eerste poging, dus `0` voert de controle één keer uit en `2` tot drie keer. Leeg gelaten gebruikt het de standaard van de sonde: 3, tenzij `PROBE_MONITOR_RETRY_LIMIT` van de sonde iets anders zegt. Elke fout wordt opnieuw geprobeerd, time-outs inbegrepen, met een pauze van één seconde tussen pogingen. Ook een geslaagde verbinding die langer dan 10 seconden duurde, wordt opnieuw gecontroleerd.

Veelgebruikte poorten:

| Poort | Dienst |
| --- | --- |
| `22` | SSH |
| `25` | SMTP |
| `80` | HTTP |
| `389` | LDAP |
| `443` | HTTPS |
| `636` | LDAP over TLS |
| `3306` | MySQL |
| `5432` | PostgreSQL |
| `6379` | Redis |
| `27017` | MongoDB |

> [!NOTE]
> Veel hostingproviders blokkeren uitgaande SMTP, en achter zo'n blokkade lijkt elke mailserver uitgevallen. Als een controle van poort `25` van een openbaar adres een time-out bereikt op een sonde die geen pings kan versturen, probeert de sonde daarom de mailservers van Google, Microsoft en Apple. De controle telt alleen als online als ook daarvan geen enkele antwoordt en de sonde sinds haar start geen openbare mailserver heeft bereikt. Om poort `25` van een mailserver betrouwbaar te controleren, draait u de monitor op een [aangepaste sonde](/docs/probe/custom-probe) die ermee mag verbinden.

## Directoryservers

Een directoryserver die hangt, neemt nog steeds verbindingen aan, dus zijn poort lijkt online terwijl niemand zich kan aanmelden. Met **Een LDAP-antwoord vereisen** ingeschakeld is de poort pas online zodra de directory erachter heeft geantwoord. Het selectievakje verschijnt onder de poort bij `389` en `636`, en bij `3268` en `3269`, de poorten van de globale catalogus van een Active Directory.

Zodra de poort de verbinding heeft geaccepteerd, vraagt de sonde naar de hoofdvermelding van de directory, waarvoor geen aanmelding nodig is. Een weigering telt ook als antwoord, bijvoorbeeld van een directory die vóór een aanmelding niets toont. De controle mislukt wanneer:

- Er geen antwoord komt binnen **Aanvraagtime-out (seconden)**, waaronder het DNS-opzoeken, de verbinding en het antwoord samen vallen. Dan is **Time-out van aanvraag** ook waar.
- De server de verbinding zonder antwoord sluit, of iets stuurt dat geen LDAP is.
- De directory antwoordt dat hij te druk of niet beschikbaar is.

Op de poorten `636` en `3269` vraagt de sonde via TLS 1.2 of nieuwer, en op elke andere poort zonder TLS. Het certificaat controleert hij niet: dat doet een [SSL-certificaatmonitor](/docs/monitor/ssl-certificate-monitor). De [verbindingstijden](#verbindingstijden) bevatten het antwoord niet.

Bij een aangepaste sonde die te oud is om te vragen, mislukt de controle en staat dat erbij: [werk hem bij](/docs/probe/custom-probe#een-sonde-bijwerken).

## Verbindingstijden

Voor een hostnaam meet de sonde de controle in twee fasen:

| Fase | Van | Tot |
| --- | --- | --- |
| **DNS-opzoeking** | Het begin van de controle | De eerste TCP-verbindingspoging |
| **TCP-verbinding** | De eerste TCP-verbindingspoging | Het accepteren van de verbinding, inclusief de tijd die nodig is om tussen IPv6- en IPv4-adressen te wisselen |

**Totale verbindingstijd (DNS + TCP)** loopt van het begin van de controle tot de verbinding wordt geaccepteerd. Het is ook de reactietijd van de poortmonitor, zodat bestaande criteria, waarschuwingen en grafieken die de reactietijd gebruiken blijven werken.

Wanneer het doel een IP-adres is, is er geen DNS-opzoeking, dus die fase valt weg. Controleresultaten van vóór de fasetijden tonen alleen de totale verbindingstijd.

## Bewakingscriteria

Criteria bepalen wanneer de poort als online, verminderd of offline telt, en of dat een incident meldt of een waarschuwing maakt. Elk criterium controleert een of meer filters:

| Filter | Voorwaarden | Wat het controleert |
| --- | --- | --- |
| **Is online** | **Waar**, **Onwaar** | Of de poort een verbinding accepteerde, en de directory erachter antwoordde als de monitor [dat vereist](#directoryservers). |
| **Total Connection Time (DNS + TCP) (in ms)** | **Groter dan**, **Kleiner dan**, **Groter dan of gelijk aan**, **Kleiner dan of gelijk aan** | De volledige verbindingstijd, inclusief het DNS-opzoeken voor een hostnaam. |
| **DNS-opzoektijd van poort (in ms)** | **Groter dan**, **Kleiner dan**, **Groter dan of gelijk aan**, **Kleiner dan of gelijk aan** | Het DNS-opzoeken vóór de eerste TCP-poging. Het heeft geen waarde wanneer het doel een IP-adres is. |
| **TCP-verbindingstijd van poort (in ms)** | **Groter dan**, **Kleiner dan**, **Groter dan of gelijk aan**, **Kleiner dan of gelijk aan** | Van de eerste TCP-poging tot de verbinding wordt geaccepteerd, inclusief het wisselen tussen IPv6 en IPv4. |
| **Time-out van aanvraag** | **Waar**, **Onwaar** | Of het DNS-opzoeken of de TCP-verbinding bij elke poging de time-out overschreed. |

Een criterium op de DNS-opzoektijd heeft niets te evalueren wanneer het doel een IP-adres is. Gebruik voor criteria die met hostnamen en IP-adressen gelijk moeten werken de totale tijd of de TCP-verbindingstijd.

Bij twee of meer filters bepaalt **Overeenkomstvoorwaarde** of **Alle** moeten overeenkomen of dat **Minstens één** filter volstaat. De **Acties** van een criterium bepalen wat het doet: de monitorstatus wijzigen, een waarschuwing maken, een incident melden, of meerdere daarvan.

### Standaardcriteria

Een nieuwe poortmonitor begint met twee criteria:

- **Offline** — de poort accepteert na alle nieuwe pogingen geen verbinding. De monitor wordt als **Offline** gemarkeerd en er wordt een incident met de naam "_monitornaam_ is offline" gemaakt. Het incident lost zichzelf op wanneer de poort weer verbindingen accepteert.
- **Bereikbaar** — de poort accepteert een verbinding. De monitor wordt als **Operationeel** gemarkeerd.

Criteria worden van boven naar beneden gecontroleerd, en het eerste dat overeenkomt bepaalt wat er gebeurt. Komt er geen overeen, dan toont de monitor zijn standaardstatus: **Operationeel**, tenzij u onder **Meer velden** onder de criteria een andere kiest.

### Over een periode evalueren

**Evalueer deze criteria over een bepaalde periode** is een selectievakje onder een filter, aangeboden voor **Is online**, **Total Connection Time (DNS + TCP) (in ms)**, **DNS-opzoektijd van poort (in ms)**, **TCP-verbindingstijd van poort (in ms)** en **Time-out van aanvraag**. Zet het aan om een venster van eerdere controles te beoordelen in plaats van alleen de laatste: kies een aggregatie onder **Evalueren** en een venster, van 2 minuten tot 24 uur, onder **Voor de laatste**.

| Aggregatie | Komt overeen wanneer |
| --- | --- |
| **Gemiddelde**, **Som**, **Maximale waarde**, **Minimale waarde**, **Percentiel** | Dat getal, over het venster, aan de voorwaarde voldoet, zoals de p95-reactietijd. Alleen numerieke filters. |
| **Alle waarden** | Elke controle in het venster aan de voorwaarde voldoet. |
| **Willekeurige waarde** | Minstens één controle in het venster aan de voorwaarde voldoet. |
| **Aantal**, **Percentage**, **Statuswijzigingen** | Hoeveel controles aan de voorwaarde voldeden, hun aandeel, of hoe vaak ze wisselden tussen wel en niet voldoen, wordt vergeleken met het getal dat eronder is ingesteld. |
| **Vorige controle** | Deze controle, vergeleken met de vorige controle van de sonde zoals ingesteld onder **Verschil met de vorige controle**: bijvoorbeeld een reactietijd die meer dan 50% hoger ligt. Een filter dat waar of onwaar is, voldoet bij de controle die aan de voorwaarde begon te voldoen. |

De optie **Alle waarden** komt pas overeen wanneer het venster echt met gegevens gevuld is. Een monitor die net is gemaakt, of een waarvan de controles niet meer werden vastgelegd, heeft niet genoeg geschiedenis om iets over de laatste N minuten te zeggen, dus het criterium wacht in plaats van overeen te komen op de ene meting die het heeft. **Willekeurige waarde** is de instelling voor "laat het me weten zodra één controle de grens overschrijdt" en slaat nog steeds meteen aan.

**Time-out van aanvraag** is geen getal dat OneUptime vastlegt. OneUptime legt daarom vast of het filter bij elke controle overeenkwam, en beoordeelt het venster aan de hand daarvan met **Alle waarden** of **Willekeurige waarde**. Of het telt dat met **Aantal**, **Percentage** of **Statuswijzigingen**. Met **Vorige controle** voldoet het filter bij de controle waarbij het begon te voldoen.

Maak het venster langer dan het monitoringinterval, zodat het meerdere controles bevat: een monitor die elke 5 minuten wordt gecontroleerd, heeft in elk venster van 5 minuten maar één controle.

**Als geen gegevens** bepaalt wat er gebeurt zolang het venster het criterium niet kan onderbouwen:

| Optie | Wat er gebeurt | Gebruik het voor |
| --- | --- | --- |
| **Ignore** (standaard) | Het criterium komt niet overeen. | Gewone drempelwaarschuwingen. |
| **Trigger** | De ontbrekende gegevens tellen als het probleem. | Controles waarbij stilte zelf een storing is. |
| **Treat As Zero** | Het venster wordt vergeleken als één nul. | Tellers waarbij geen gebeurtenissen echt nul betekent. |

### Voorbeeldcriteria

| Doel | Filter | Voorwaarde | Waarde |
| --- | --- | --- | --- |
| Offline wanneer de poort dicht is | **Is online** | **Onwaar** | — |
| Waarschuwen wanneer verbinden traag gaat | **Total Connection Time (DNS + TCP) (in ms)** | **Groter dan** | `500` |
| De dienst als verminderd markeren wanneer hij traag verbindt | **Total Connection Time (DNS + TCP) (in ms)** | **Groter dan** | `200` |
| Waarschuwen wanneer DNS traag is | **DNS-opzoektijd van poort (in ms)** | **Groter dan** | `100` |
| Waarschuwen wanneer de TCP-handshake traag is | **TCP-verbindingstijd van poort (in ms)** | **Groter dan** | `250` |

## Problemen oplossen

:::details De dienst draait, maar de monitor meldt offline
De sonde kon geen verbinding openen: een firewall laat haar vallen, de dienst luistert alleen op een privé-interface, of de poort klopt niet. De hoofdoorzaak van het incident, en **Monitoringlogboeken** bij de monitor, tonen de fout, en **Netwerkpad op het moment van de storing** toont hoe ver de route kwam. Laat de sondes door de firewall, of gebruik een [aangepaste sonde](/docs/probe/custom-probe) binnen het netwerk.
:::

:::details De DNS-opzoektijd is altijd leeg
Het doel is een IP-adres, dus er valt niets op te zoeken. Gebruik in plaats daarvan **Total Connection Time (DNS + TCP) (in ms)** of **TCP-verbindingstijd van poort (in ms)**.
:::

:::details Ik moet een UDP-dienst controleren
Poortmonitoren openen alleen TCP-verbindingen. Gebruik voor een DNS-server een [DNS-monitor](/docs/monitor/dns-monitor), en voor een tijdserver op UDP-poort 123 een [NTP-monitor](/docs/monitor/ntp-monitor). Beide sturen echte query's.
:::

## Volgende stappen

:::cards
- [Ping-monitor](/docs/monitor/ping-monitor): Controleren of de host zelf bereikbaar is.
- [SSL-certificaat-monitor](/docs/monitor/ssl-certificate-monitor): Het certificaat op een TLS-poort controleren.
- [Databasegezondheid-monitor](/docs/monitor/database-health-monitor): Verder kijken dan een open poort en de gezondheid van een database bewaken.
- [Aangepaste sondes](/docs/probe/custom-probe): Poorten in uw eigen netwerk controleren.
:::
