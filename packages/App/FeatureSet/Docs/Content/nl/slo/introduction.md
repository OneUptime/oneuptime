# SLO's – Overzicht

Een service level objective (SLO) is een betrouwbaarheidsdoel voor wat u draait, zoals "99,9% van de tijd beschikbaar over een voortschrijdende periode van 30 dagen" of "99,9% van de checkout-aanvragen slaagt". OneUptime meet elke SLO elke 5 minuten tegen zijn doel, zodat u in plaats van "werkt het nu?" kunt antwoorden op "zijn we betrouwbaar genoeg geweest, over een periode die voor onze gebruikers telt, en hoeveel ruimte voor fouten hebben we nog?". De [Woordenlijst](/docs/introduction/glossary#slo) zet SLO's naast de andere woorden die OneUptime gebruikt.

:::cards
- [Een SLO aanmaken](#een-slo-aanmaken): Wat hij meet, een naam en een doel. Al het andere begint met een standaardwaarde.
- [Monitoren en monitorregels](/docs/slo/monitor-rules): Kies de monitoren die een SLO meet.
- [SLO's voor aanvragen en latentie](/docs/slo/request-slos): Meet de aanvragen van services, uit hun traces.
- [Foutbudgetten](/docs/slo/error-budget): Hoeveel downtime een doel toestaat en hoe het budget herstelt.
- [Waarschuwingen en incidenten voor verbruikssnelheid](/docs/slo/burn-rate-alerts): Waarschuw uw team als het budget te snel opraakt.
:::

## Zo werkt het

Een SLO meet een van twee dingen. Een SLO voor monitorbeschikbaarheid leest de statustijdlijnen van de monitoren die eraan gekoppeld zijn: dezelfde gegevens die uw statuspagina's tonen. Een SLO voor aanvragen telt de aanvragen die zijn services afhandelen, uit hun traces: zie [SLO's voor aanvragen en latentie](/docs/slo/request-slos). De rest van deze pagina beschrijft SLO's voor monitorbeschikbaarheid, en SLO's voor aanvragen werken op dezelfde manier, tenzij er iets anders staat. Daaruit berekent OneUptime welk deel van het compliancevenster goede tijd was, hoeveel van het foutbudget over is en hoe snel het opraakt. Tijd waarin de bewaking van een monitor uit staat, telt niet mee: niets controleert de monitor dan, dus die tijd verbruikt geen foutbudget en telt ook niet als goede tijd. Hetzelfde geldt voor de tijd vóór de eerste controle van een monitor: zolang niets een monitor heeft gecontroleerd, is zijn status alleen de operationele status waarmee elke monitor wordt aangemaakt, dus een SLO wordt gemeten vanaf de eerste controles van zijn monitoren, en een SLO waarvan nog niets de monitoren heeft gecontroleerd, heeft niets te meten tot ze worden gecontroleerd. Ook weggelaten wordt de tijd dat een met de hand gemeld incident een monitor pauzeert zonder hem in een status te zetten (zie [Bewaking terwijl een incident open is](/docs/incidents/declaring-incidents#bewaking-terwijl-een-incident-open-is)).

```mermaid title="Van monitorcontroles naar de status van een SLO"
flowchart TB
    monitors["Monitoren gekoppeld aan de SLO"] --> timeline["Hun statustijdlijnen"]
    timeline --> sli["SLI: aandeel goede tijd<br/>in het compliancevenster"]
    sli --> budget["Resterend foutbudget"]
    budget --> status["Status: Gezond, At Risk<br/>of Budget Exhausted"]
    status --> owners["Eigenaren van de SLO<br/>krijgen een melding"]
    timeline --> burn["Verbruikssnelheid over<br/>de vensters van elke regel"]
    burn --> rules["Waarschuwingen en incidenten<br/>voor uw dienstdoende team"]
```

## Belangrijke begrippen

De woorden die in heel OneUptime worden gebruikt, staan in de [Woordenlijst](/docs/introduction/glossary).

| Begrip | Betekenis |
| --- | --- |
| **SLI** (service level indicator) | De meting: het percentage van het compliancevenster waarin de monitoren van de SLO beschikbaar waren, of van de aanvragen van zijn services die goed waren. |
| **SLO** (service level objective) | Een doel voor de SLI, bijvoorbeeld "minstens 99,9% over de laatste 30 dagen". |
| **Foutbudget** | De downtime die het doel toestaat: `(100% − target) × window`. Bij 99,9% over 30 dagen is dat 43 minuten en 12 seconden. Voor een SLO voor aanvragen zijn het de slechte aanvragen die het doel toestaat: één op elke 1.000 bij 99,9%. |
| **Verbruikssnelheid** | Hoe snel het budget wordt uitgegeven, vergeleken met een gelijkmatig tempo. Bij een verbruikssnelheid van 1 is het budget precies aan het eind van het venster op. |

Een foutbudget maakt betrouwbaarheid tot iets wat u kunt uitgeven. Is er veel over, release dan sneller en neem risico's; is er weinig over, rem dan af en investeer in stabiliteit. De SLO geeft dat gesprek een getal dat iedereen ziet.

## Een SLO aanmaken

U hebt een rol nodig die SLO's mag aanmaken: Projecteigenaar, Projectbeheerder of een aangepaste rol met de machtiging Create Service Level Objective.

:::steps
### SLO's openen

Open **SLOs** via het menu **Producten** in de bovenbalk. Het staat in de eerste groep, naast monitoren en incidenten. Klik op **Serviceniveaudoelstelling aanmaken**.

### Kiezen wat de SLO meet

Laat onder **Wat het meet** de keuze **Beschikbaarheid van monitoren** staan om te meten welk deel van de tijd monitoren beschikbaar zijn. Kies **Succes van aanvragen** of **Latentie van aanvragen** om in plaats daarvan de aanvragen van services te meten, en kies hun **Services**: zie [SLO's voor aanvragen en latentie](/docs/slo/request-slos). Kies **Metriek** om de goede gebeurtenissen te tellen in een teller of een histogram dat uw services sturen: zie [SLO's op basis van een metriek](/docs/slo/request-slos#slos-op-basis-van-een-metriek). Klik op **Volgende**.

### Een naam en een doel geven

Vul een **Naam** in, bijvoorbeeld "API Availability", en een **Doel (%)**: het deel van de tijd, of van de aanvragen, dat goed moet zijn. Het doel begint op `99.9`. Het moet groter zijn dan 0 en hoogstens 99,999, omdat een doel van 100% geen foutbudget overlaat om te volgen.

### De standaardwaarden onder Meer velden controleren

**Meer velden** is ingeklapt, met een regel die zegt wat de standaardwaarden doen: de SLO wordt gemeten over een voortschrijdend venster van 30 dagen en komt in gevaar zodra er minder dan 20% van het foutbudget over is. Klap het uit om een van de velden in de tabel hieronder te wijzigen.

### De SLO opslaan

Klik op **Serviceniveaudoelstelling aanmaken**. OneUptime opent de nieuwe SLO. Het **Overzicht** van een SLO voor monitorbeschikbaarheid toont **Choose what this SLO measures**, omdat hij nog geen monitoren heeft.

### Monitoren koppelen

Klik voor een SLO voor monitorbeschikbaarheid op **Een monitorregel maken** om elke overeenkomende monitor te koppelen, nu en later, of op **Monitoren toevoegen** om ze met de hand te kiezen. Zie [Monitoren en monitorregels](/docs/slo/monitor-rules).

### De eerste cijfers zien binnenkomen

OneUptime evalueert ingeschakelde SLO's elke 5 minuten. De SLI, het foutbudget en de verbruiksgrafiek verschijnen na de eerste evaluatie die monitoren heeft om te meten, of aanvragen om te tellen.
:::

De velden onder **Meer velden**:

| Veld | Wat u instelt | Standaard |
| --- | --- | --- |
| **Beschrijving** | Waar de SLO voor dient. | Leeg |
| **Risicodrempel (%)** | Het deel van het resterende foutbudget waarbij de SLO naar **Risico** gaat. Een geheel getal van 0 tot 100. | 20 |
| **Type venster** | **Voortschrijdend**: de laatste N dagen, die herstellen naarmate oude downtime uit het venster valt. **Kalendermaand**: elke maand op zichzelf, teruggezet op de 1e. | **Voortschrijdend** |
| **Venster (dagen)** | Alleen voortschrijdende vensters: hoeveel dagen terug te kijken, van 1 tot 366. Gebruikelijk is 28 of 30. | 30 |
| **Tijdzone** | Alleen kalendermaanden: de tijdzone waarin elke maand begint en eindigt. | UTC |
| **Servicetijden** | Welke uren tellen: **De klok rond**, of **Alleen tijdens servicetijden**, zoals maandag tot en met vrijdag van 09:00 tot 17:00. Zie [Servicetijden](#servicetijden). | **De klok rond** |
| **Labels** | Labels om SLO's te ordenen en te filteren. | Geen |

Alles wat bepaalt hoe de SLO meet, begint met een standaardwaarde die u later wijzigt:

| Instelling | Een nieuwe SLO begint met | Waar te wijzigen |
| --- | --- | --- |
| Monitoren | Geen | **Monitoren** of **Monitorregels** |
| Downtime-statussen | Alle niet-operationele statussen van het project | **Instellingen** → **Downtimeberekening** |
| Modus voor meerdere monitoren | **Willekeurige monitor uitgevallen** | **Instellingen** → **Downtimeberekening** |
| Evaluatie | Aan | **Instellingen** → **Evaluatie** |
| Regels voor verbruikssnelheid | Een regel **Fast burn**, een regel **Slow burn** en een regel **Slow leak**, afgestemd op het venster | **Verbruikssnelheidsregels** |

## Waaruit een SLO bestaat

| Onderdeel | Wat het bepaalt |
| --- | --- |
| Wat hij meet | **Beschikbaarheid van monitoren**, **Succes van aanvragen** of **Latentie van aanvragen**. |
| Monitoren of services | Waar de SLI vandaan komt: monitoren, met de hand of met monitorregels gekoppeld (zie [Monitoren en monitorregels](/docs/slo/monitor-rules)), of de services waarvan een SLO voor aanvragen de aanvragen telt. |
| Doel | Het deel goede tijd dat de SLO belooft, groter dan 0 en hoogstens 99,999. |
| Compliancevenster | De periode waarover de SLI en het budget worden gemeten: een voortschrijdend venster van 1 tot 366 dagen, of een kalendermaand. |
| Servicetijden | Welke uren van die periode tellen: allemaal, of alleen de uren waarin u er voor uw klanten bent. |
| Risicodrempel | Het deel van het resterende budget waarbij de SLO naar **Risico** gaat. |
| Downtime-statussen | Welke monitorstatussen als downtime tellen. |
| Modus voor meerdere monitoren | Hoe de downtime van meerdere monitoren wordt gecombineerd. |

### Welke statussen als downtime tellen

Elke SLO heeft een eigen lijst monitorstatussen die als downtime tellen. Een nieuwe SLO begint met alle statussen van het project die niet als operationeel zijn gemarkeerd, zoals Degraded en Offline, net als uw statuspagina's. Wijzig de lijst onder **Instellingen** → **Downtimeberekening**. Laat hem leeg om alle niet-operationele statussen te tellen, ook statussen die later aan het project worden toegevoegd.

> [!TIP]
> Meet dezelfde monitoren op twee manieren met twee SLO's: een strikte beschikbaarheids-SLO waarin zowel Degraded als Offline tellen, en een ruimere SLO voor volledige uitval waarin alleen Offline telt.

### Compliancevensters

| Venstertype | Hoe het werkt |
| --- | --- |
| **Voortschrijdend** | Kijkt vanaf nu een vast aantal dagen terug. Oude downtime valt uit het venster, dus het budget komt geleidelijk terug. |
| **Kalendermaand** | Meet vanaf de eerste van de maand, in de tijdzone van de SLO (standaard UTC). Het hele budget komt aan het begin van elke maand terug. |

### Servicetijden

Een SLO telt elk uur van elke dag, tenzij u hem servicetijden geeft: de uren waarin u uw klanten belooft dat de service werkt, zoals maandag tot en met zaterdag van 08:00 tot 20:00 en zondag van 09:00 tot 19:00. Een storing 's nachts kost dan niets van het foutbudget, en een rustige nacht maakt een storing om twaalf uur 's middags niet goed.

Kies **Alleen tijdens servicetijden** onder **Servicetijden**, in **Meer velden** wanneer u de SLO aanmaakt, of later in **Instellingen** → **Servicetijden**. De tijden beginnen als maandag tot en met vrijdag van 09:00 tot 17:00 in uw eigen tijdzone. Wijzig de dagen en de tijden, klik op **Meer tijden toevoegen** voor dagen met andere tijden, en kies onder **Feestdagen** een feestdagenkalender zodat de feestdagen ervan niet tellen: zie [Feestdagen](/docs/on-call/schedules#feestdagen).

- **Servicetijden meten, ze dempen nooit.** Controles, incidenten, waarschuwingen en bereikbaarheidsdienst gaan de klok rond door.
- **Elk getal gaat over de servicetijden**: de SLI, het foutbudget, de verbruikssnelheid, de grafieken en het [Maandrapport](#het-maandrapport). Een regel ernaast zegt over welke tijden ze gaan.
- **Het venster houdt zijn lengte.** Een voortschrijdend venster van 30 dagen is nog steeds de laatste 30 dagen, en het budget is een deel van de servicetijden daarin: zie [Het budget van servicetijden](/docs/slo/error-budget#het-budget-van-servicetijden).
- **Erbuiten staat de SLO stil.** Zijn getallen, zijn status en zijn open waarschuwingen voor verbruikssnelheid blijven zoals ze waren toen de servicetijden eindigden, en gaan verder met de volgende.
- **U kunt ze op elk moment wijzigen.** De SLO en zijn rapport worden opnieuw gemeten over de nieuwe tijden. Punten die al in zijn geschiedenisgrafieken staan, blijven.
- **Een [releasecontrole](/docs/slo/release-checks) houdt er geen rekening mee**, omdat een release ook 's nachts mis kan gaan.

Via de API of Terraform zijn de tijden `serviceHours`, in dezelfde vorm als de werktijden van een bereikbaarheidsregel, met `serviceHoursTimezone` en `serviceHoursHolidayCalendarId`: zie [Waarden die als JSON worden geschreven](/docs/api-reference/api-reference#waarden-die-als-json-worden-geschreven).

### Meerdere monitoren in één SLO

Als een SLO meer dan één monitor meet, bepaalt de **Modus voor meerdere monitoren** hoe hun downtime wordt gecombineerd. Een nieuwe SLO gebruikt **Willekeurige monitor uitgevallen**.

| Modus | Hoe downtime telt | Gebruik als |
| --- | --- | --- |
| **Willekeurige monitor uitgevallen** | Elk moment waarop minstens één monitor uitvalt, telt als downtime voor de hele SLO. Overlappende uitval telt één keer. | De monitoren samen één dienst vormen: valt er één uit, dan merken gebruikers het. |
| **Gemiddelde monitorseconden** | De downtime van elke monitor telt apart, gemiddeld over alle bewaakte tijd: SLI = 1 − (seconden uitval van alle monitoren ÷ bewaakte seconden van alle monitoren). | De monitoren een vloot van vergelijkbare resources zijn en gedeeltelijke impact gedeeltelijk moet tellen. |

Stel dat monitor A van 10:00 tot 11:00 uitvalt terwijl monitor B beschikbaar blijft. **Willekeurige monitor uitgevallen** registreert 60 minuten downtime; **Gemiddelde monitorseconden** registreert het equivalent van 30 minuten, omdat een van de twee monitoren een uur uitviel. In die modus wordt ook het budget in monitorseconden geteld: zie [Foutbudgetten](/docs/slo/error-budget).

## Status van de SLO

OneUptime geeft elke geëvalueerde SLO een status:

| Status | Wat het betekent |
| --- | --- |
| **Gezond** | Er is meer budget over dan de risicodrempel. |
| **Risico** | Het resterende budget is gedaald tot de risicodrempel of lager: standaard 20%. |
| **Budget uitgeput** | Het budget is helemaal op, of overschreden. |
| **Wachten** | Nog niets heeft zijn monitoren gecontroleerd: een monitor die een minuut geleden is aangemaakt, of een zelfgehoste sonde die niet verbonden is. Hij wordt gemeten vanaf hun eerste controle. Een SLO die alleen buiten zijn [servicetijden](#servicetijden) is gemeten, wacht op de volgende. |
| **Verkeerd geconfigureerd** | De SLO kan niet worden gemeten: hij heeft geen monitoren, zijn monitoren bestaan niet meer of hebben in zijn venster nog geen status geregistreerd, of zijn doel valt buiten het bereik. Een SLO voor aanvragen is verkeerd geconfigureerd zonder services, zonder latentiedrempel, of zolang zijn services in zijn venster nog geen aanvraag hebben afgehandeld. |
| **Gepauzeerd** | Alle monitoren die hij meet, zijn gearchiveerd of hebben actieve bewaking uitgeschakeld, met de hand, door een handmatig incident of door gepland onderhoud. Hij gaat vanzelf verder zodra een van die monitoren weer wordt bewaakt. |

Een uitgeschakelde of gearchiveerde SLO wordt niet geëvalueerd, dus zijn status blijft zoals hij was; de SLO-lijst toont in plaats daarvan een badge **Uitgeschakeld** of **Gearchiveerd**. De eigenaren van een SLO krijgen een melding als de status verandert in **Risico** of **Budget uitgeput**: zie [Foutbudgetten](/docs/slo/error-budget). Een regel kan statuswijzigingen ook in Slack, Microsoft Teams, Mattermost of Matrix plaatsen: zie [Statuswijzigingen](/docs/slo/error-budget-policy#statuswijzigingen).

## De SLO-lijst

De pagina **SLOs** toont elke niet-gearchiveerde SLO, met status, SLI, resterend budget, verbruikssnelheid, doel, venster, monitoren, labels en eigenaren. De kolom **Wat het meet** toont bij een aanvraag-SLO de services waar hij bij een uptime-SLO de monitoren toont, en het filter **Services** vindt de SLO's die een service meten.

- De tegels boven de lijst tellen SLO's per status: **Gezond**, **Risico**, **Budget uitgeput**, **Wachten**, **Verkeerd geconfigureerd**, **Gepauzeerd** en **Uitgeschakeld**. Ze verschijnen zodra er een SLO is die niet gearchiveerd is. Klik op een tegel om alleen die SLO's te zien, en nog eens om alle te zien.
- Selecteer SLO's om in één keer labels en eigenaren toe te voegen of te verwijderen, ze in of uit te schakelen, ze de [aanbevolen regels voor verbruikssnelheid](/docs/slo/burn-rate-alerts#ze-aan-veel-slos-tegelijk-toevoegen) te geven die ze missen of het [aanbevolen foutbudgetbeleid](/docs/slo/error-budget-policy#het-aanbevolen-beleid), ze te archiveren of ze te verwijderen.
- Het filter **Implementaties** toont de SLO's waarvan het foutbudgetbeleid implementaties op dit moment bevriest, of de SLO's waar het ze toestaat. Toon de kolom **Implementaties** via de kolomkiezer van de lijst om te zien sinds wanneer elk ervan bevroren is: zie [Implementatiepoort](/docs/slo/error-budget-policy#implementatiepoort).
- De sectie **Instellingen** van het zijmenu bevat **Labelregels** en **Eigenaarsregels**, die nieuwe SLO's labelen en eigenaren geven: zie [Label- en eigenaarsregels](/docs/slo/label-and-owner-rules).
- De sectie **Geavanceerd** van het zijmenu bevat **Gearchiveerd**, de lijst met gearchiveerde SLO's.

## De pagina's van een SLO

Open een SLO om zijn pagina's in het zijmenu te zien:

| Pagina | Wat hij toont |
| --- | --- |
| **Overzicht** | De status, de kerncijfers, de verbranding van het foutbudget, recente activiteit, open waarschuwingen en incidenten en de regels voor verbruikssnelheid. |
| **Metrieken** | De `oneuptime.slo.*`-metrics van de SLO, zijn foutbudgetgeschiedenis op lange termijn en de metrics van de incidenten en waarschuwingen die hem raken. Zie [SLO-metrics en -dashboards](/docs/slo/metrics). |
| **Maandrapport** | Hoe de SLO het elke kalendermaand en over de hele periode deed. Zie [Het maandrapport](#het-maandrapport). |
| **Incidenten** | De incidenten die zijn regels voor verbruikssnelheid en zijn foutbudgetbeleid hebben gemeld. De badge telt de open incidenten. |
| **Waarschuwingen** | De waarschuwingen die zijn regels voor verbruikssnelheid en zijn foutbudgetbeleid hebben gegeven. De badge telt de open waarschuwingen. |
| **Feed** | Wat er met de SLO is gebeurd, als tijdlijn. Zie [SLO-feed en auditlogboeken](/docs/slo/feed-and-audit-logs). |
| **Monitoren** | De monitoren die hij meet, en of elke monitor door een persoon of een regel is gekoppeld. Alleen SLO's voor monitorbeschikbaarheid. |
| **Monitorregels** | De regels die overeenkomende monitoren koppelen. Alleen SLO's voor monitorbeschikbaarheid. |
| **Verbruikssnelheidsregels** | De regels die waarschuwingen geven en incidenten melden als het budget te snel opraakt. |
| **Foutbudgetbeleid** | Wat het team heeft afgesproken te doen terwijl het foutbudget opraakt, en de waarschuwingen en incidenten die elk niveau van het beleid geeft. Zie [Foutbudgetbeleid](/docs/slo/error-budget-policy). |
| **Eigenaren** | De gebruikers en teams die over zijn statuswijzigingen horen. |
| **Instellingen** | Wat hij meet, het doel, de complianceperiode, de servicetijden, de downtimeberekening, de evaluatieschakelaar en de archiefkaart. |
| **Auditlogboeken** | Wie de SLO, zijn regels en zijn eigenaren heeft gewijzigd, en wanneer. |
| **SLO verwijderen** | Verwijdert de SLO definitief en lost de open waarschuwingen en incidenten voor verbruikssnelheid op. |

**Monitoren** staat in de sectie **Overzicht**, onder **Overzicht**; **Monitorregels**, **Verbruikssnelheidsregels** en **Foutbudgetbeleid** in een sectie **Regels**; en **Eigenaren**, **Instellingen**, **Auditlogboeken** en **SLO verwijderen** in een sectie **Geavanceerd**. **Regels** en **Geavanceerd** beginnen ingeklapt, net als een sectie **Ontwikkelaars** om de SLO vanuit code te beheren: klik op de titel van een sectie om hem te openen.

Als iets een SLO verhindert te meten, zegt een banner bovenaan elk van zijn pagina's wat er mis is en linkt hij naar de pagina die het oplost: zie [Problemen oplossen](#problemen-oplossen).

### Het overzicht

Het **Overzicht** beantwoordt "zitten we binnen het budget?", van boven naar beneden:

- **De samenvatting**: de status, een zin over wat die betekent en de beschrijving. Ernaast staan **Vernieuwen** en wanneer de SLO voor het laatst is geëvalueerd. Daaronder staan het doel, het **Nalevingsvenster** (met een vulindicator zolang een jong voortschrijdend venster zich vult: zie [Jonge SLO's en de vulindicator van het venster](#jonge-slos-en-de-vulindicator-van-het-venster)), het aantal monitoren (of de services van een SLO voor aanvragen) en de eigenaren, met **Eigenaren toevoegen** om er daar meteen een toe te voegen.
- **De kerncijfers**:
  - **SLI**: het deel goede tijd in het venster, en hoeveel het boven of onder het doel zit.
  - **Foutbudget over**: een percentage, een duur zoals "12 min, 30 sec over van 43 min, 12 sec" (voor een SLO voor aanvragen een aantal slechte aanvragen) en een balk met een markering op de risicodrempel. Als het budget is overschreden, toont het **Budget overschreden** en met hoeveel.
  - **Verbruikssnelheid**: hoe snel het budget wordt uitgegeven over de laatste 60 minuten, de periode die de standaardregel voor snel verbruik gebruikt. Wordt oranje boven 1× en rood, met **Regeldrempel bereikt**, bij de laagste drempel van de ingeschakelde regels voor verbruikssnelheid van de SLO die 6 uur of minder terugkijken. Een uur zegt weinig over een regel die dagen terugkijkt, zoals **Slow leak**, dus wordt ze niet met zo'n regel vergeleken.
  - **Resterende looptijd van budget**: hoelang het budget in dit tempo meegaat. Zie [Foutbudgetten](/docs/slo/error-budget#looptijd-van-het-budget).
- **Burn-down van foutbudget**: het resterende budget over het huidige venster. Zie [Foutbudgetten](/docs/slo/error-budget#verbranding-van-het-foutbudget).
- **Recente activiteit**: de nieuwste items in de feed van de SLO.
- **SLO-details**: de naam, de beschrijving en de labels, de enige instellingen die op het overzicht worden bewerkt.
- **Open waarschuwingen en incidenten**: wat de regels voor verbruikssnelheid op dit moment open hebben.
- **Burn rate rules**: de drempel van elke ingeschakelde regel naast de huidige verbruikssnelheid, voor regels die 6 uur of minder terugkijken, en wat de regel meldt.

Als de SLO in een niveau van zijn foutbudgetbeleid zit, toont het **Overzicht** ook dat niveau en wat het team daarin heeft afgesproken: zie [Foutbudgetbeleid](/docs/slo/error-budget-policy).

De kaart **Gebruikt door** toont de verbruikssnelheidsregels en de niveaus van het foutbudgetbeleid die op de SLO werken, en de dashboards die haar tonen. De SLO archiveren of verwijderen zegt deze eerst: haar regels en niveaus verdwijnen met haar.

### Instellingen

De pagina **Instellingen** brengt samen hoe een SLO meet, één kaart per onderdeel:

| Kaart | Wat u wijzigt | Goed om te weten |
| --- | --- | --- |
| **Wat het meet** | **Wat het meet**, **Services**, **Latentiedrempel (ms)**, **Aanvraagfilter** en **Metriek**, met **Bewerken wat het meet**. | Een SLO voor aanvragen telt zijn aanvragen na een wijziging opnieuw vanaf het begin. |
| **Doelstelling** | **Doel (%)** en **Risicodrempel (%)**, met **Doelstelling bewerken**. | Toont de downtime die het doel toestaat, bijvoorbeeld "43 min, 12 sec downtime per venster van 30 dagen". |
| **Nalevingsperiode** | **Type venster**, **Venster (dagen)** en **Tijdzone**, met **Periode bewerken**. | Regels voor verbruikssnelheid houden hun drempels als het venster verandert, dus controleer ze daarna. |
| **Servicetijden** | Welke uren tellen, de **Tijdzone van de servicetijden** en de **Feestdagen** die niet tellen, met **Servicetijden bewerken**. | De klok rond totdat u het wijzigt. Zie [Servicetijden](#servicetijden). |
| **Downtimeberekening** | **Modus voor meerdere monitoren** en **Downtime-monitorstatussen**, met **Downtimeberekening bewerken**. | Alleen SLO's voor monitorbeschikbaarheid. Zonder statussen tellen alle niet-operationele statussen, ook statussen die later worden toegevoegd. |
| **Evaluatie** | De schakelaar **Dit SLO evalueren**, die opslaat zodra u hem omzet. | Uitzetten vraagt om bevestiging, omdat het ook de open waarschuwingen en incidenten voor verbruikssnelheid van de SLO oplost. |
| **SLO archiveren** | **Archiveren** of **Uit het archief halen**. | Zie [Een SLO archiveren](#een-slo-archiveren). |

Na een wijziging van wat hij meet, het doel, de periode, de servicetijden of de downtimeberekening evalueert OneUptime de SLO opnieuw bij de volgende uitvoering.

### Het maandrapport

Het **Maandrapport** toont hoe de SLO het deed in elke kalendermaand van de afgelopen **3 maanden**, **6 maanden**, **9 maanden** of **12 maanden**, of van een kalenderjaar. Elke maand toont zijn SLI, zijn uitvaltijd (bij een aanvraag-SLO de mislukte of trage aanvragen, bij een metriek-SLO de slechte gebeurtenissen), het deel van zijn foutbudget dat hij gebruikte, en zijn resultaat:

| Resultaat | Wat het betekent |
| --- | --- |
| Voldaan | De maand is voorbij en zijn SLI haalde het doel. |
| Niet gehaald | De maand is voorbij en haalde het doel niet, of de maand loopt nog en heeft al meer uitvaltijd dan de hele maand toestaat. |
| Op koers | De maand loopt nog en zijn SLI tot nu toe haalt het doel. |
| Onder het doel | De maand loopt nog en zijn SLI tot nu toe ligt onder het doel. |
| Geen gegevens | Die maand is niets gemeten. |

De rij **Totaal** meet de hele periode als één geheel. Een SLO met meerdere monitoren krijgt ook een tabel **Per monitor**: de eigen SLI van elke monitor in elke maand, met eerst de monitor die de SLO het meest kostte. **CSV downloaden** slaat het rapport op als bestand voor een spreadsheet.

Voor het rapport wordt niets extra opgeslagen. Elke maand wordt bij het openen berekend uit de statusgeschiedenis van de monitoren, met de monitoren, uitvaltijdstatussen en het doel van de SLO zoals ze nu zijn, zodat het rapport teruggaat tot vóór het aanmaken van de SLO. De maanden van een aanvraag-SLO komen uit de aanvragen die OneUptime ervoor telde, die van een metriek-SLO uit de gebeurtenissen van zijn metriek; OneUptime bewaart ze 400 dagen. De maanden volgen de tijdzone van de SLO, of UTC als die er geen heeft. Bij een SLO met [servicetijden](#servicetijden) tellen in elke maand alleen die, en de pagina en het bestand zeggen welke tijden dat zijn.

De API antwoordt met hetzelfde rapport:

```bash
curl -sS "https://oneuptime.com/api/service-level-objective/<slo-id>/monthly-report?months=12" \
  -H "ApiKey: $ONEUPTIME_API_KEY"
```

Vraag met `months` 1 tot 24 maanden op die eindigen met de huidige maand, of een kalenderjaar met `year`, zoals `year=2025`. Bij een SLO met servicetijden zegt het antwoord dat ook, met `serviceHours` en `serviceHoursTimezone`, en `serviceHoursExceptHolidays` wanneer feestdagen worden weggelaten.

## Een SLO archiveren

Archiveer een SLO die u niet meer meet maar wilt bewaren, zoals een uitgefaseerde dienst of het doel van vorig jaar. Archiveer hem via **Instellingen** → **SLO archiveren**, of selecteer SLO's in de lijst en kies **Archiveren**.

Een gearchiveerde SLO:

- is verborgen in de SLO-lijst, de statustegels ervan en de SLO-kiezers en -lijsten van dashboards;
- wordt niet geëvalueerd: zijn cijfers blijven zoals bij de laatste evaluatie, zijn regels voor verbruikssnelheid gaan niet af en hij stuurt geen metrics;
- krijgt zijn open waarschuwingen en incidenten voor verbruikssnelheid opgelost;
- behoudt zijn instellingen, geschiedenis, regels en eigenaren. Zijn monitorregels houden zijn monitorlijst bij, zodat hij met de juiste monitoren verdergaat.

Gearchiveerde SLO's staan op de pagina **Gearchiveerd**, onder **Geavanceerd** in het zijmenu van de SLO-lijst. Selecteer ze daar en kies **Uit het archief halen** om ze terug te halen: ze worden bij de volgende uitvoering opnieuw geëvalueerd, met de SLI en het budget herberekend uit de geschiedenis van hun monitoren.

Archiveren en evaluatie uitzetten zijn aparte schakelaars. Een SLO die uitgeschakeld was voordat hij werd gearchiveerd, blijft uitgeschakeld als u hem uit het archief haalt: zet hem weer aan met **Evaluatie aanzetten** in zijn banner, of met **Dit SLO evalueren** onder **Instellingen** → **Evaluatie**.

| U wilt | Doe dit |
| --- | --- |
| Een tijdje stoppen met meten en hem in de lijst houden | Zet de evaluatie uit |
| Hem uitfaseren maar zijn geschiedenis en instellingen bewaren | Archiveer hem |
| Hem voorgoed weghalen | Verwijder hem |

## SLO's in waarschuwingen, incidenten en monitoren

Elke waarschuwing en elk incident dat een regel voor verbruikssnelheid aanmaakt, is gekoppeld aan zijn SLO:

- De pagina van de waarschuwing of het incident toont de SLO onder **Getroffen resources**, met een link ernaartoe.
- De lijsten van waarschuwingen en incidenten tonen de SLO bij de getroffen resources, en het filter **Getroffen resources** beperkt een lijst tot één SLO.
- De pagina's **Waarschuwingen** en **Incidenten** van de SLO tonen ze, en hun badges in het zijmenu tellen de open items.

OneUptime legt deze koppeling als een regel de waarschuwing of het incident aanmaakt; u kunt hem niet met de hand toevoegen, en het bewerken van de waarschuwing of het incident haalt hem nooit weg.

Het zijmenu van een monitor heeft ook een pagina **SLOs**: de SLO's die die monitor meten, zodat u weet welke doelen ervan afhangen voordat u hem pauzeert of wijzigt.

## Jonge SLO's en de vulindicator van het venster

Een SLO met een voortschrijdend venster die jonger is dan zijn venster, wordt gemeten over de gegevens die er tot nu toe zijn: een SLO van 30 dagen die gisteren is aangemaakt, heeft één dag aan gegevens. Zijn foutbudget begint klein en groeit naarmate het venster zich vult, dus zijn eerste cijfers schommelen meer dan later.

Zolang dat zo is, zegt het **Overzicht** het: de samenvatting toont een indicator **Venster 23% gevuld** (**Venster minder dan 1% gevuld** op de eerste dag), en de tegel **Foutbudget over** herhaalt het onder zijn getal. Beide verdwijnen als het venster vol is. SLO's met een kalendermaand tonen ze nooit, omdat hun budget vanaf de eerste dag de hele maand dekt, en SLO's in de modus **Gemiddelde monitorseconden** ook niet, omdat hun budget over de monitoren heen wordt geteld. Een SLO voor aanvragen toont ze zolang OneUptime de oudere aanvragen van zijn services nog telt: zie [SLO's voor aanvragen en latentie](/docs/slo/request-slos#hoe-aanvragen-worden-geteld). Een SLO met [servicetijden](#servicetijden) toont geen van beide.

## Problemen oplossen

Een banner bovenaan de pagina's van de SLO zegt wat hem verhindert te meten:

| Banner | Wat het betekent | Wat te doen |
| --- | --- | --- |
| **Geen monitoren gekoppeld** | De SLO heeft geen monitoren, dus er valt niets te meten. | Koppel monitoren of maak een monitorregel. |
| **Wachten op de SLO-evaluatie** | Er zijn monitoren gekoppeld, maar de laatste evaluatie had geen statusgegevens van ze. | Controleer of de monitoren worden gecontroleerd. De cijfers verschijnen na de volgende evaluatie met gegevens. |
| **Wachten op de eerste controle** | Er zijn monitoren gekoppeld, maar nog niets heeft ze gecontroleerd: een monitor die een minuut geleden is aangemaakt, of een zelfgehoste sonde die niet verbonden is. | Niets: de SLO wordt gemeten vanaf hun eerste controle. Blijft die uit, open dan de monitoren om te zien waarom. |
| **Wachten op de servicetijden** | Tijdens de [servicetijden](#servicetijden) van de SLO is nog niets gemeten: hij is bijvoorbeeld aangemaakt nadat ze voor die dag waren afgelopen. | Niets: hij wordt gemeten vanaf de volgende. |
| **De meting is gepauzeerd** | Alle monitoren die hij meet, zijn gearchiveerd of hebben actieve bewaking uitgeschakeld. | Zet de bewaking van minstens één monitor weer aan, of wacht tot het onderhoud voorbij is. |
| **Het doel valt buiten het bereik** | Het doel is niet groter dan 0 en kleiner dan 100. | Stel een doel zoals 99,9 in onder **Instellingen** → **Doelstelling**. |
| **Deze SLO is uitgeschakeld** | De evaluatie staat uit. | Klik op **Evaluatie aanzetten**. |
| **Deze SLO is gearchiveerd** | De SLO is gearchiveerd. | Haal hem uit het archief onder **Instellingen**. |
| **Nog niet geëvalueerd** | De SLO is net aangemaakt. | Wacht op de eerste evaluatie, hooguit een paar minuten. |
| **Geen services gekozen** | Een SLO voor aanvragen heeft geen services, dus er zijn geen aanvragen om te tellen. | Kies zijn services onder **Instellingen** → **Wat het meet**. |
| **Geen latentiedrempel** | Een SLO voor latentie van aanvragen heeft geen drempel, dus geen enkele aanvraag kan als snel genoeg tellen. | Stel de **Latentiedrempel (ms)** in onder **Instellingen** → **Wat het meet**. |
| **Wachten op aanvragen** | Geen van de services van een SLO voor aanvragen heeft in zijn venster al een aanvraag afgehandeld. | Controleer of de services traces naar OneUptime sturen. De cijfers verschijnen na de volgende evaluatie die een aanvraag telt. |
| **Geen metriek om te tellen** | Een SLO voor een metriek heeft geen metriek die hij kan tellen: er is geen metriek gekozen, of er is niet ingesteld hoe zijn goede gebeurtenissen van de andere worden onderscheiden. | Kies de metriek, en de voorwaarde of waarde voor zijn goede gebeurtenissen, onder **Instellingen** → **Wat het meet**. |
| **Wachten op de metriek** | Geen van de services van een SLO voor een metriek heeft in zijn venster al een gebeurtenis van zijn metriek gestuurd. | Controleer of de services de metriek naar OneUptime sturen, onder de naam die de SLO telt. De cijfers verschijnen na de volgende evaluatie die een gebeurtenis telt. |

## Volgende stappen

:::cards
- [Monitoren en monitorregels](/docs/slo/monitor-rules): Koppel monitoren met de hand of met regels.
- [SLO's voor aanvragen en latentie](/docs/slo/request-slos): Meet de aanvragen van een service uit zijn traces.
- [Foutbudgetten](/docs/slo/error-budget): De budgetberekening, de looptijd en hoe het budget terugkomt.
- [Releasecontroles](/docs/slo/release-checks): Draai een release terug die het foutbudget opbrandt.
:::
