# Een monitor maken

Een monitor controleert iets wat u beheert, zoals een website, een API, een host of een Kubernetes-cluster, en laat het u weten wanneer het niet meer werkt. **Monitor maken** vraagt eerst wat u wilt bewaken, dan wat er gecontroleerd wordt en daarna hoe vaak. Alles behalve het type, de naam en wat er gecontroleerd wordt, begint met standaardwaarden die bij de meeste monitoren passen.

Voor een website of API leidt een begeleide installatie u in plaats daarvan van het adres tot een testoproep: klik op **Begeleide installatie** in de lege lijst **Monitoren**, of onder **Hoe het werkt**. Ook **Monitor maken** biedt die aan, zodra u **Website** of **API** kiest. Zie [Weten wanneer uw website of API uitvalt](/docs/guides/website-down).

> [!NOTE]
> Om een monitor te maken hebt u de rol Projecteigenaar, Projectbeheerder, Projectlid, Monitorbeheerder of Monitorlid nodig, of een aangepaste rol met de machtiging Create Monitor.

## Wat te bewaken

De eerste stap vraagt wat u wilt bewaken, waar het te vinden is en hoe de monitor heet.

:::steps
### Monitor maken openen

Ga naar **Monitoren** en klik op **Monitor maken**. Het formulier opent op de eerste stap, **Wat te bewaken**.

### Het monitortype kiezen

De eerste vraag is het **Monitortype**: wat wilt u bewaken?

- De zes types die het vaakst worden gemaakt staan bovenaan: **Website**, **API**, **Ping**, **Poort**, **SSL-certificaat** en **Inkomende aanvraag**, voor heartbeats van cronjobs en webhooks.
- **Meer monitortypen** toont alle andere types onder hun categorie, zoals **Infrastructuur** (Kubernetes, Docker, host) en **Telemetrie** (logboeken, metrieken, traces). **Handmatig**, een monitor waarvan u de status zelf instelt, en **Sondestatus**, die u laat weten wanneer een sonde de verbinding verliest, staan onder **Overig**.
- Of typ in het zoekvak. Het kent de woorden die u al gebruikt, zoals `k8s`, `postgres`, `heartbeat` of `tls`, en **Enter** kiest de eerste treffer.

Het gekozen type krimpt tot één regel. Klik op **Wijzigen** om een ander te kiezen; druk tijdens het kiezen op **Escape** om het type te houden dat u had.

### Invullen waar het te vinden is

Een type waarvan de controle één adres geldt, vraagt dat direct na het type: de **Website-URL** van een website of een SSL-certificaat, de **API-URL** van een API, de host of het IP-adres om te pingen, een host en zijn **Poort**, of een NTP-server. Het vak toont een voorbeeld. Onder het adres van een website of API laat **Caches bij elke controle omzeilen** zien hoe u er een waarde in zet die bij elke controle verandert. Andere types vragen in de volgende stap waar gekeken wordt, zoals het domein van een DNS-monitor of de verbinding van een database.

### De monitor een naam geven

Vul de **Naam** in. Na een adres vult die zich vanzelf in, bijvoorbeeld met `example.com`, totdat u er zelf een schrijft. Die wordt gebruikt in waarschuwingen en in de titels van incidenten. **Beschrijving** en **Labels** zijn optioneel en wachten onder **Meer velden**. In een project dat Netwerk gebruikt, staat daar ook **Netwerklocatie**: die zegt waar de monitor is, en [de gezondheid van de locatie telt hem mee](/docs/monitor/network-sites#monitoren-op-een-locatie).

Een **Handmatig**-monitor heeft niets meer nodig, dus **Monitor maken** staat op deze stap. Klik bij elk ander type op **Volgende**.
:::

## Criteria

De tweede stap vraagt wat er gecontroleerd wordt en bepaalt wat als een probleem telt.

:::steps
### Invullen wat er gecontroleerd wordt

Deze stap opent op de rest van wat de controle leest. Een monitor van één adres toont dat onder **Monitordoel**, met wat hij verder nodig heeft, zoals de aanvraagmethode van een API; andere types vragen hier om een domein, een query, een cluster of een logfilter. Instellingen die de meeste monitoren nooit wijzigen, zoals time-outs en nieuwe pogingen, zijn ingeklapt onder **Meer velden**.

Voor een monitor die sondes controleren, voert **Monitor testen** de controle één keer uit voordat u opslaat, op een sonde die de monitor controleert: klik op **Test uitvoeren**, of kies eerst een andere sonde onder **Selecteer sonde**. **Testresultaat van monitor** zegt aan welk criterium het antwoord voldoet en wat er zou volgen (de status, het incident of de waarschuwing en wie bericht krijgt), en toont daarna wat de sonde vond.

### De criteria nakijken

Daaronder bepalen de **Criteria** wanneer de monitor van status verandert, een incident meldt of een waarschuwing maakt. Een nieuwe monitor begint met criteria die bij de meeste monitoren passen, elk ingeklapt tot één regel die zegt wat het controleert en wat het doet. Een nieuwe websitemonitor wordt bijvoorbeeld als offline gemarkeerd en meldt een incident wanneer de site niet antwoordt of antwoordt met een foutstatuscode.

Klik op een criterium om het te openen en te wijzigen. **Criteria toevoegen** voegt er een toe, geopend en klaar om in te vullen. Om de volgorde te wijzigen, sleept u een criterium aan de greep links ervan.

Een logs-, traces-, uitzonderingen- of metrics-monitor vraagt in plaats daarvan waarover hij u moet informeren, en stelt één regel in gewone woorden in: wat er bewaakt wordt, **Wanneer waarschuwen** en **Wat er gebeurt**, met een grafiek van wat de regel zou hebben opgevangen. Zie [Logs-monitor](/docs/monitor/logs-monitor#een-logs-monitor-maken).

### Naar de volgende stap gaan

Klik op **Volgende**. Niets op deze stap wordt als ontbrekend gemarkeerd voordat u op **Volgende** klikt.
:::

### Hoe criteria worden geëvalueerd

Het resultaat van elke controle gaat van boven naar beneden door de criteria, en het eerste dat overeenkomt bepaalt wat er gebeurt. Dat criterium kan de status van de monitor wijzigen, een incident melden, een waarschuwing maken of een combinatie daarvan. Een criterium dat geen status wijzigt, beslist er geen: het eerste criterium eronder dat overeenkomt en de status wijzigt, zet die. Komt er geen overeen, dan toont de monitor zijn **Standaard monitorstatus**, ingesteld onder **Meer velden** onder de criteria (**Operationeel**, tenzij u een andere kiest).

```mermaid title="Van een controle naar een status, een incident of een waarschuwing"
flowchart TB
    check["Het resultaat van een controle"] --> criteria{"Eerste criterium<br/>dat overeenkomt"}
    criteria -->|"Geen komt overeen"| fallback["Standaard monitorstatus"]
    criteria -->|"Eén komt overeen"| actions
    subgraph actions["Wat dat criterium doet"]
        direction LR
        status["De status<br/>wijzigen"]
        incident["Een incident<br/>melden"]
        alert["Een waarschuwing<br/>maken"]
    end
```

Incidenten en waarschuwingen die automatisch worden opgelost, zoals die van de standaardcriteria, lossen zichzelf op zodra hun criterium niet meer overeenkomt. Een monitor die door meer dan één sonde wordt gecontroleerd, verandert pas wanneer zijn sondes het eens zijn: standaard moet elke ingeschakelde en verbonden sonde tot hetzelfde resultaat komen. Om minder te eisen, stelt u **Sonde-overeenstemming** in op de pagina **Configuratie → Sondes en interval** van de monitor. Alles wat een criterium kan bevatten, en de statussen die een monitor kan tonen, vindt u in [Criteria en statussen](/docs/monitor/criteria-and-statuses).

## Sondes en interval

Monitoren die sondes controleren eindigen met deze stap: Website, API, Ping, IP, Poort, SSL-certificaat, DNS, DNSSEC, NTP, Domein, SQL-query, Databasegezondheid, Synthetische monitor, Aangepaste JavaScript-code en Externe statuspagina. **Sondes** zijn de machines die de controles uitvoeren, en de standaardsondes van uw project zijn al geselecteerd. Het **Bewakingsinterval** begint bij **Elke 5 minuten**.

:::steps
### De sondes kiezen

Houd de geselecteerde **Sondes** of kies andere. Een monitor zonder sondes wordt nooit gecontroleerd. Om iets in een privénetwerk te controleren, draait u een [aangepaste sonde](/docs/probe/custom-probe) in dat netwerk en kiest u die hier.

### Kiezen hoe vaak er gecontroleerd wordt

Kies een **Bewakingsinterval**, van **Elke minuut** tot **Elke week**. Monitoren van het type Synthetische monitor, Aangepaste JavaScript-code en SSL-certificaat krijgen intervallen van 5 minuten of langer aangeboden. Een sonde geeft elke controle 90% van het interval: een mislukte poging wordt alleen herhaald als er nog tijd is voor een even lange, en een poging van een controle van het type Website, API, Ping, IP, Poort of SSL-certificaat krijgt alleen de resterende tijd als haar time-out langer is. Een sonde controleert een monitor nooit twee keer tegelijk: loopt een controle langer dan het interval, dan begint de volgende zodra ze klaar is. Elke monitor wordt gecontroleerd in zijn eigen minuut van zijn interval, zodat een sonde ze niet allemaal tegelijk hoeft te controleren: zie [Wanneer sondes controleren](/docs/monitor/criteria-and-statuses#wanneer-sondes-controleren).

### De monitor maken

Klik op **Monitor maken**. De pagina van de nieuwe monitor opent. Slack en Microsoft Teams horen van de monitor zodra zijn eigenaren en labels zijn toegevoegd, zodat een meldingsregel die vraagt wie eigenaar is van een monitor, of welke labels hij heeft, zijn aanmaakbericht plaatst, en zijn eerste status volgt op dat bericht. Om later de sondes of het interval te wijzigen, opent u **Configuratie → Sondes en interval** op die pagina.
:::

Alle andere types behalve Manual worden vanuit de stap **Criteria** gemaakt.

## Beginnen vanuit een sjabloon of een link

Een monitorsjabloon, en de links die elders in OneUptime een monitor maken (op een metriekgrafiek, een netwerkapparaat of een detectieregel), openen **Monitor maken** met het type al gekozen en de rest ingevuld. Klik op **Wijzigen** om een ander type te kiezen. Het formulier van een sjabloon gebruikt dezelfde typekiezer: zie [Monitorsjablonen](/docs/monitor/monitor-templates).

Om nog een monitor te maken zoals een die u al hebt, klikt u op **Dupliceren** in het menu van zijn rij onder **Monitoren**, of op **Monitor dupliceren** op zijn pagina **Instellingen**. De kopie heeft de instellingen, de afhankelijkheden en de sondes van het origineel, elk aan of uit zoals daar. Ze begint met de bewaking uitgeschakeld, zodat ze niet twee keer waarschuwt voor hetzelfde probleem. Eigenaren en de koppeling met een sjabloon blijven bij het origineel, net als de toegang tot [monitorgeheimen](/docs/monitor/monitor-secrets): kies ook de kopie bij elk geheim dat haar controles gebruiken.

Elk monitortype heeft een eigen pagina met zijn instellingen, zijn standaardcriteria en voorbeelden. Goede plekken om verder te gaan:

:::cards
- [Website-monitor](/docs/monitor/website-monitor): Controleren of een pagina laadt, en wat die antwoordt.
- [API-monitor](/docs/monitor/api-monitor): Een endpoint aanroepen met een methode, headers en een body.
- [Criteria en statussen](/docs/monitor/criteria-and-statuses): Wat de status van elke monitor bepaalt.
- [Monitorsjablonen](/docs/monitor/monitor-templates): Veel monitoren maken vanuit één configuratie en ze gelijk houden.
- [Monitorgroepen](/docs/monitor/monitor-groups): Meerdere monitoren tot één status samenvoegen.
- [Incidenten](/docs/incidents/index): Wat er gebeurt nadat een monitor een incident meldt.
:::
