# Website-monitor

Een websitemonitor controleert of een webpagina antwoordt. Bij elke controle vraagt een sonde de URL van de pagina op, en de monitor gaat offline en meldt een incident wanneer de pagina niet antwoordt of met een fout antwoordt. Om een endpoint aan te roepen met een methode, headers of een body, gebruikt u in plaats daarvan een [API-monitor](/docs/monitor/api-monitor).

> [!TIP]
> Nieuw hier? Volg eerst de handleiding: [Weten wanneer uw website of API uitvalt](/docs/guides/website-down).

:::cards
- [De monitor maken](#een-websitemonitor-maken): Zes stappen in het dashboard.
- [Configuratieopties](#configuratieopties): URL-plaatshouders, omleidingen, certificaten, time-outs en nieuwe pogingen.
- [Bewakingscriteria](#bewakingscriteria): Wat standaard als bereikbaar of uitgevallen telt.
- [Problemen oplossen](#problemen-oplossen): Wanneer de monitor en uw browser het niet eens zijn.
:::

## Hoe het werkt

Bij elke controle vraagt een sonde de URL op, volgt omleidingen en legt vast wat er terugkwam: de statuscode, de reactietijd, de headers en, wanneer een criterium die nodig heeft, de body. Een aanvraag die mislukt, een time-out bereikt, antwoordt met een status `4xx` of `5xx`, of langer duurt dan 10 seconden, wordt opnieuw geprobeerd, tot het aantal nieuwe pogingen dat u toestaat. Dat gebeurt niet als de criteria van de monitor dat antwoord accepteren zoals het is. Daarna haalt OneUptime het resultaat door de criteria van de monitor.

```mermaid title="Eén controle van een website"
flowchart TB
    subgraph probe["Op de sonde"]
        direction TB
        request["De URL opvragen"] --> answer{"Snel antwoord<br/>onder 400?"}
        answer -->|"Nee, pogingen over"| request
    end
    answer -->|"Ja, of geen pogingen meer"| criteria{"Criteria,<br/>van boven naar beneden"}
    criteria -->|"Geen antwoord, 4xx of 5xx"| down["Offline, incident gemeld"]
    criteria -->|"2xx of 3xx"| up["Operationeel"]
```

Wanneer geen van de criteria van de monitor de body van het antwoord leest (een filter **Antwoordlichaam** of **JavaScript-expressie**), stuurt de sonde een aanvraag `HEAD` in plaats van een `GET`, en herhaalt die als `GET` als de server `HEAD` weigert. De toegangslogboeken van uw server kunnen beide tonen. Heeft een server `HEAD` beantwoord met `405` of `501`, dan stuurt die monitor het volgende uur meteen `GET`. Een monitor waarvan de criteria alleen een foutstatus als online tellen, zoals de `401` van een pagina achter een aanmelding, stuurt altijd `GET`.

De sonde controleert het certificaat van de site zoals een browser dat doet, ook of de uitgever het heeft ingetrokken. Een ingetrokken certificaat laat de controle mislukken zoals een verlopen certificaat: de monitor gaat offline en de oorzaak van de fout zegt dat het certificaat is ingetrokken. **Zelfondertekende certificaten toestaan** zet deze controles uit voor de eigen hostnaam van de monitor.

Een sonde die haar eigen netwerkverbinding kwijt is, meldt geen resultaat, en kan uw site dus niet als offline markeren.

## Voordat u begint

- **Een rol die monitoren mag maken**: Projecteigenaar, Projectbeheerder, Projectlid, Monitorbeheerder of Monitorlid, of een aangepaste rol met de machtiging Create Monitor.
- **Een sonde die de site kan bereiken.** De standaardsondes van uw project worden voor elke nieuwe monitor gekozen. Staat er een firewall voor de site, sta dan de [IP-adressen van de sondes van OneUptime Cloud](/docs/configuration/ip-addresses) toe. De controles dragen de `User-Agent` `OneUptime-Probe/<version>`, dus een botfilter kan ze doorlaten op de naam `OneUptime-Probe`. Elke client kan die naam sturen, dus ga af op de adressen waar u ze kent. Een site in een privénetwerk heeft een [aangepaste sonde](/docs/probe/custom-probe) in dat netwerk nodig, die privéadressen mag bereiken: zie [Toegang tot privénetwerk](/docs/self-hosted/private-network-access).

## Een websitemonitor maken

:::steps
### Een nieuwe monitor beginnen

Ga naar **Monitoren** en klik op **Monitor maken**. Kies onder **Monitortype** het type **Website**.

### De URL invullen

Vul onder **Website-URL** het volledige adres van de pagina in, inclusief `https://`, zoals `https://example.com`.

### Hem een naam geven

De **Naam** wordt ingevuld met wat u invulde, zoals `example.com`. Houd die of vul uw eigen naam in, zoals `Marketing site`, en klik dan op **Volgende**.

### Hem testen

Om omleidingen, certificaten, de time-out of nieuwe pogingen te wijzigen, opent u **Meer velden** onder **Monitordoel** (zie [Configuratieopties](#configuratieopties)). Klik op **Monitor testen**: de test begint op een sonde die de monitor controleert. Kies desgewenst een andere onder **Selecteer sonde** en klik dan op **Test uitvoeren**. **Testresultaat van monitor** toont wat de sonde terugkreeg. Het zegt ook aan welk criterium het antwoord voldoet en wat er zou volgen: de status, het incident of de waarschuwing, en wie bericht krijgt.

### De criteria nakijken

**Criteria** begint met de [standaardcriteria](#standaardcriteria): offline wanneer de site niet of met een fout antwoordt, online bij elke status `2xx` of `3xx`. Wijzig ze indien nodig en klik dan op **Volgende**.

### Sondes kiezen en maken

Houd of wijzig de **Sondes** en het **Bewakingsinterval** (het begint bij **Elke 5 minuten**) en klik dan op **Monitor maken**. De pagina van de monitor opent.
:::

## Configuratieopties

### Website-URL

De pagina die gecontroleerd wordt, als volledige URL met schema: `https://example.com`, `https://example.com/pricing` of `http://example.com:8080/health`. U kunt een [monitorgeheim](/docs/monitor/monitor-secrets) in de URL zetten als `{{monitorSecrets.NAME}}`, bijvoorbeeld een token in de querystring. De fout van een mislukte controle noemt de URL alleen met schema, host en poort, zoals `https://example.com`, dus het geheim wordt nooit getoond.

### Dynamische URL-plaatshouders

Wanneer er een CDN of caching-proxy voor de site staat, kan een sonde uit de cache worden beantwoord in plaats van door uw server. Om langs de cache te komen, voegt u een plaatshouder aan de URL toe; de sonde vervangt die bij elke controle door een nieuwe waarde.

| Plaatshouder | Vervangen door | Voorbeeldwaarde |
| --- | --- | --- |
| `{{timestamp}}` | De huidige Unix-tijd, in seconden | `1719500000` |
| `{{random}}` | Een willekeurige, unieke tekenreeks van 32 hexadecimale tekens | `3f2b8c1d9e7a4b6c8d0e1f2a3b4c5d6e` |

Een URL met een plaatshouder:

```text
https://example.com/health?cb={{timestamp}}
```

Wat de sonde opvraagt bij twee controles met vijf minuten ertussen:

```text
https://example.com/health?cb=1719500000
https://example.com/health?cb=1719500300
```

Gebruik `{{random}}` op dezelfde manier: `https://example.com/health?nocache={{random}}`.

### Meer velden

Deze instellingen zijn ingeklapt onder **Meer velden**, in **Monitordoel**. De ingeklapte kop noemt ze en toont welke u hebt gewijzigd.

| Veld | Standaard | Wat het doet |
| --- | --- | --- |
| **Omleidingen niet volgen** | Uit | Het eerste antwoord beoordelen in plaats van omleidingen te volgen. Zie [hieronder](#omleidingen-niet-volgen). |
| **Zelfondertekende certificaten toestaan** | Uit | De validatie van het TLS-certificaat overslaan voor de eigen hostnaam van de monitor. |
| **Clientcertificaat gebruiken (mTLS)** | Uit | Een clientcertificaat en een privésleutel aanbieden. Zie [Clientcertificaat (mTLS)](#clientcertificaat-mtls). |
| **Aanvraagtime-out (seconden)** | `60` | Hoe lang er op elke poging wordt gewacht. Het maximum is 60 seconden. |
| **Nieuwe pogingen bij mislukking** | Standaard van de sonde, meestal `3` | Hoe vaak een mislukte poging opnieuw wordt geprobeerd. Het maximum is 3. Zie [Nieuwe pogingen en time-outs](#nieuwe-pogingen-en-time-outs). |

#### Omleidingen niet volgen

Standaard volgt de sonde omleidingen (`301`, `302`, `303`, `307` en `308`), tot 10 ervan, en beoordeelt de pagina waarop ze uitkomt. Zet **Omleidingen niet volgen** aan om in plaats daarvan het omleidingsantwoord zelf te beoordelen, bijvoorbeeld om te controleren dat `http://` naar `https://` omleidt. De [standaardcriteria](#standaardcriteria) tellen een omleidingsantwoord als online.

**Zelfondertekende certificaten toestaan** volgt omleidingen die op de eigen hostnaam van de monitor blijven. Een omleiding naar een andere hostnaam wordt zoals gewoonlijk gecontroleerd.

#### Clientcertificaat (mTLS)

Vereist de site wederzijdse TLS, zet dan **Clientcertificaat gebruiken (mTLS)** aan en vul in:

| Veld | Wat u invult |
| --- | --- |
| **Clientcertificaat (PEM)** | Het PEM-gecodeerde clientcertificaat dat wordt aangeboden. |
| **Privésleutel van client (PEM)** | De bijbehorende PEM-gecodeerde privésleutel. |
| **Wachtwoordzin voor privésleutel van client** | Optioneel. De wachtwoordzin, alleen als de privésleutel versleuteld is. |

Dit komt overeen met de opties `--cert` en `--key` van curl:

```bash
curl --cert client.crt --key client.key https://example.com/health
```

Om de sleutel buiten de instellingen van de monitor te houden, bewaart u het certificaat en de sleutel als [monitorgeheimen](/docs/monitor/monitor-secrets) en vult u `{{monitorSecrets.NAME}}` in deze velden in. Geheimen worden op de server ingevuld, en hun waarden verschijnen nooit in het dashboard.

Het clientcertificaat wordt alleen aangeboden zolang de aanvraag op de oorsprong van de URL van de monitor blijft (hetzelfde schema, dezelfde host en dezelfde poort). Na een omleiding naar een andere oorsprong gaat de sonde zonder verder.

#### Nieuwe pogingen en time-outs

**Nieuwe pogingen bij mislukking** telt de nieuwe pogingen _na_ de eerste poging, dus `0` voert de controle één keer uit en `2` tot drie keer. Leeg gelaten gebruikt het de standaard van de sonde: 3, tenzij `PROBE_MONITOR_RETRY_LIMIT` van de sonde iets anders zegt. De sonde wacht één seconde tussen pogingen. Een controle moet passen in 90% van het bewakingsinterval: elke poging krijgt de volledige **Aanvraagtime-out (seconden)**, of de resterende tijd als die korter is, en een mislukte poging wordt alleen herhaald als er nog tijd is voor een even lange. Een monitor die elke minuut wordt gecontroleerd, krijgt met de standaard van 60 seconden één poging van 54 seconden als er niets antwoordt.

Deze fouten worden opnieuw geprobeerd: verbindingsfouten, time-outs, antwoorden `4xx` en `5xx`, en antwoorden die trager zijn dan 10 seconden. Deze niet, omdat opnieuw proberen er niets aan verandert: een ongeldige of geblokkeerde URL, meer dan 10 omleidingen en een antwoord groter dan 512 KiB. Ook een status `4xx` of `5xx` die uw criteria als online tellen niet, zoals de `401` van een pagina achter een aanmelding of de `404` van een adres dat weg moet blijven. Een antwoord dat trager is dan 10 seconden wordt alleen opnieuw geprobeerd als een criterium de reactietijd leest.

## Bewakingscriteria

Criteria bepalen wanneer de website als online, verminderd of offline telt, en of dat een incident meldt of een waarschuwing maakt. Elk criterium controleert een of meer filters:

| Filter | Voorwaarden | Wat het controleert |
| --- | --- | --- |
| **Is online** | **Waar**, **Onwaar** | Of de site überhaupt antwoordde, ongeacht de statuscode. |
| **Reactiestatuscode** | **Gelijk aan**, **Niet gelijk aan**, **Groter dan**, **Kleiner dan**, **Groter dan of gelijk aan**, **Kleiner dan of gelijk aan** | De HTTP-statuscode. |
| **Reactietijd (in ms)** | **Groter dan**, **Kleiner dan**, **Groter dan of gelijk aan**, **Kleiner dan of gelijk aan** | Hoe lang de aanvraag duurde, omleidingen inbegrepen. |
| **Antwoordlichaam** | **Bevat**, **Bevat niet** | Tekst in de body van het antwoord. De vergelijking is hoofdlettergevoelig. |
| **Reactieheader** | **Bevat**, **Bevat niet** | Of het antwoord een header met deze naam heeft. Vul de naam in kleine letters in, zoals `x-cache`. |
| **Waarde van reactieheader** | **Bevat**, **Bevat niet** | Of een header precies deze waarde heeft, vergeleken in kleine letters, zoals `no-store`. |
| **JavaScript-expressie** | **Resulteert in waar** | Een expressie over het antwoord. Zie [JavaScript-expressies](/docs/monitor/javascript-expression). |
| **Time-out van aanvraag** | **Waar**, **Onwaar** | Of de aanvraag bij elke poging een time-out bereikte. |

**Criteria toevoegen** voegt een criterium toe dat al naar zijn filter is genoemd, bijvoorbeeld _Response Time (in ms) is above 3000_. De naam verandert mee met de filters totdat u zelf een naam typt. Een beschrijving is optioneel: om er een toe te voegen, opent u de **Instellingen** van het criterium.

Bij twee of meer filters bepaalt **Overeenkomstvoorwaarde** of **Alle** moeten overeenkomen of dat **Minstens één** filter volstaat. De **Acties** van een criterium bepalen wat het doet: de monitorstatus wijzigen, een waarschuwing maken, een incident melden, of meerdere daarvan.

### Standaardcriteria

Een nieuwe websitemonitor begint met twee criteria, zodat hij werkt zonder dat u iets wijzigt:

- **Offline** — de website antwoordt niet, of antwoordt met een statuscode van `400` of hoger (of lager dan `200`). De monitor wordt als **Offline** gemarkeerd en er wordt een incident gemaakt. Het incident lost zichzelf op wanneer de website terug is.
- **Bereikbaar** — de website antwoordt met een willekeurige statuscode `2xx` of `3xx`, zoals `200`, `204` of `301`. De monitor wordt als **Operationeel** gemarkeerd.

In de lijst met criteria zijn ze naar de monitor genoemd: "Controleer of _monitornaam_ offline is" en "Controleer of _monitornaam_ online is".

Een pagina die `204 No Content` antwoordt, of een omleiding die u bewaakt met **Omleidingen niet volgen** aan, telt dus als bereikbaar. Betekent voor u maar één statuscode gezond, wijzig dan beide criteria op de pagina **Configuratie → Criteria** van de monitor: bijvoorbeeld **Reactiestatuscode** / **Gelijk aan** / `200` in het online-criterium en **Niet gelijk aan** / `200` in het offline-criterium, in plaats van de twee statuscodefilters die elk heeft.

Criteria worden van boven naar beneden gecontroleerd, en het eerste dat overeenkomt bepaalt wat er gebeurt.

Komt er geen overeen, dan valt de monitor terug op zijn standaardstatus: **Operationeel**, tenzij u onder **Meer velden** onder de criteria een andere kiest. De ingeklapte kop van **Meer velden** toont welke status dat is.

Monitoren die zijn gemaakt voordat OneUptime deze standaarden wijzigde, houden de criteria waarmee ze zijn gemaakt, die alleen `200` als online tellen. Monitoren die via de API of Terraform zijn gemaakt, gebruiken de criteria die u meestuurt.

### Over een periode evalueren

**Evalueer deze criteria over een bepaalde periode** is een selectievakje onder een filter, aangeboden voor **Is online**, **Reactiestatuscode**, **Reactietijd (in ms)**, **Antwoordlichaam**, **Reactieheader**, **Waarde van reactieheader**, **JavaScript-expressie** en **Time-out van aanvraag**. Zet het aan om een venster van eerdere controles te beoordelen in plaats van alleen de laatste: kies een aggregatie onder **Evalueren** en een venster, van 2 minuten tot 24 uur, onder **Voor de laatste**.

| Aggregatie | Komt overeen wanneer |
| --- | --- |
| **Gemiddelde**, **Som**, **Maximale waarde**, **Minimale waarde**, **Percentiel** | Dat getal, over het venster, aan de voorwaarde voldoet, zoals de p95-reactietijd. Alleen numerieke filters. |
| **Alle waarden** | Elke controle in het venster aan de voorwaarde voldoet. |
| **Willekeurige waarde** | Minstens één controle in het venster aan de voorwaarde voldoet. |
| **Aantal**, **Percentage**, **Statuswijzigingen** | Hoeveel controles aan de voorwaarde voldeden, hun aandeel, of hoe vaak ze wisselden tussen wel en niet voldoen, wordt vergeleken met het getal dat eronder is ingesteld. |
| **Vorige controle** | Deze controle, vergeleken met de vorige controle van de sonde zoals ingesteld onder **Verschil met de vorige controle**: bijvoorbeeld een reactietijd die meer dan 50% hoger ligt. Een filter dat waar of onwaar is, voldoet bij de controle die aan de voorwaarde begon te voldoen. |

De optie **Alle waarden** komt pas overeen wanneer het venster echt met gegevens gevuld is. Een monitor die net is gemaakt, of een waarvan de controles niet meer werden vastgelegd, heeft niet genoeg geschiedenis om iets over de laatste N minuten te zeggen, dus het criterium wacht in plaats van overeen te komen op de ene meting die het heeft. **Willekeurige waarde** is de instelling voor "laat het me weten zodra één controle de grens overschrijdt" en slaat nog steeds meteen aan.

Een body, een header, een headerwaarde of een expressie is geen getal dat OneUptime vastlegt. Voor die filters en voor **Time-out van aanvraag** legt OneUptime daarom vast of het filter bij elke controle overeenkwam, en beoordeelt het venster aan de hand daarvan met **Alle waarden** of **Willekeurige waarde**. Of het telt dat met **Aantal**, **Percentage** of **Statuswijzigingen**. Zo doorstaat een monitor een herstart. Een app die opstart, antwoordt misschien met `200` en een tijdelijke pagina zoals `Application starting...`; met **Alle waarden** zet een filter **Antwoordlichaam** dat naar de titel van de app zoekt de monitor pas offline als de tijdelijke pagina het hele venster heeft geduurd. Met **Vorige controle** voldoet het filter bij de controle waarbij het begon te voldoen.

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
| De site als verminderd markeren wanneer hij traag is | **Reactietijd (in ms)** | **Groter dan** | `3000` |
| Een foutpagina opvangen die met `200` wordt geleverd | **Antwoordlichaam** | **Bevat niet** | `Welcome` |
| Controleren of een CDN-header aanwezig is | **Reactieheader** | **Bevat** | `x-cache` |
| Alleen `200` als gezond accepteren | **Reactiestatuscode** | **Gelijk aan** | `200` |

Zet om een herstart te doorstaan **Evalueer deze criteria over een bepaalde periode** aan voor het filter op de antwoordbody en kies **Alle waarden** over 15 minuten.

## Problemen oplossen

:::details De monitor is offline, maar de site laadt in mijn browser
De sonde kreeg een ander antwoord dan uw browser. De hoofdoorzaak van het incident, en **Monitoringlogboeken** bij de monitor, tonen wat de sonde zag. Veelvoorkomende oorzaken:

- Een firewall of botfilter blokkeert de sondes. Sta de [IP-adressen van de sondes van OneUptime Cloud](/docs/configuration/ip-addresses) toe. Een botfilter kan de controles ook doorlaten op de `User-Agent` die ze dragen, `OneUptime-Probe/<version>`.
- De site is alleen in uw netwerk bereikbaar. Gebruik een [aangepaste sonde](/docs/probe/custom-probe) daarbinnen.
- Het certificaat is zelfondertekend of van een private certificeringsinstantie. Zet **Zelfondertekende certificaten toestaan** aan, of bewaak het certificaat apart met een [SSL-certificaatmonitor](/docs/monitor/ssl-certificate-monitor).
:::

:::details De controle mislukt met "Remote response exceeded the allowed size."
De sonde leest hoogstens 512 KiB van een antwoord, en deze pagina is groter. Richt de monitor op een kleinere pagina, zoals een health-endpoint, of verwijder de filters **Antwoordlichaam** en **JavaScript-expressie** zodat de sonde alleen de headers nodig heeft.
:::

:::details De controle mislukt met "Monitor target exceeded 10 redirects."
De URL leidt meer dan 10 keer om, meestal in een lus. Open de URL met `curl -IL` om de keten te zien, en richt de monitor op de pagina waarop de keten zou moeten eindigen.
:::

:::details De controle mislukt met een melding over een privénetwerkadres
De URL wordt omgezet naar een privéadres, en de sonde die de controle uitvoerde mag geen privéadressen bereiken. Zet dat op een zelfgehoste sonde aan met `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS`: zie [Toegang tot privénetwerk](/docs/self-hosted/private-network-access).
:::

## Volgende stappen

:::cards
- [API-monitor](/docs/monitor/api-monitor): Een endpoint aanroepen met een methode, headers en een body.
- [SSL-certificaat-monitor](/docs/monitor/ssl-certificate-monitor): Gewaarschuwd worden voordat het certificaat van de site verloopt.
- [Monitor-geheimen](/docs/monitor/monitor-secrets): Tokens en sleutels buiten de monitorinstellingen houden.
- [Incidenten](/docs/incidents/index): Wat er gebeurt nadat de monitor er een meldt.
:::
