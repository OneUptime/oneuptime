# Incidentstatussen en ernstniveaus

Elk incident draagt twee indelingen: een **status** die zegt waar het in je respons staat, en een **ernst** die zegt hoeveel pijn het doet. Deze pagina legt uit wat elke status doet, hoe je eigen statussen toevoegt en hoe ernstniveaus worden gerangschikt — voor iedereen die incidenten instelt, of wil weten waarom een incident wel of niet oproep, oploste of op een statuspagina verscheen.

:::cards
- [Eigen statussen toevoegen](#eigen-statussen-toevoegen): Geef je respons vorm, en zie waarvoor elke status telt.
- [Wat bevestigen doet](#wat-bevestigen-doet): Het oproepen stopt en de SLA wordt als beantwoord gemarkeerd.
- [Wat oplossen doet](#wat-oplossen-doet): Monitoren worden vrijgegeven en de SLA wordt afgesloten.
- [Abonnees informeren](#statuspagina-abonnees-informeren-over-een-statuswijziging): De poorten waar een statuswijziging doorheen gaat voordat een statuspagina ervan hoort.
:::

## Hoe het werkt

In het dashboard lijken statussen en ernstniveaus op elkaar — allebei verschijnen ze als gekleurde labels in de incidentenlijst en als een gekleurde stip vóór de naam overal waar je er een kiest, en allebei zijn het lijsten van het project die je kunt hernoemen en een andere kleur kunt geven. Ze doen heel verschillend werk.

Statussen sturen gedrag. Drie booleaanse vlaggen op de statusrijen bepalen samen met de volgorde van de statussen welke incidenten als actief tellen, welke knoppen in de kop van het incident verschijnen, wanneer de SLA-klok stopt en wanneer het incident van je statuspagina verdwijnt. Ernstniveaus sturen op zichzelf niets — het zijn labels die de impact beschrijven, en waarop andere regels kunnen filteren.

```mermaid title="Incidenten gaan alleen omlaag in de lijst; waar een status staat, bepaalt waarvoor hij telt"
flowchart TB
    subgraph open["Telt als niet bevestigd"]
        identified["Identified"]
    end
    subgraph working["Telt als bevestigd"]
        acknowledged["Bevestigd"]
        mitigated["Mitigated (eigen)"]
    end
    subgraph done["Telt als opgelost"]
        resolved["Opgelost"]
        closed["Closed (eigen)"]
    end
    identified --> acknowledged
    acknowledged --> mitigated
    mitigated --> resolved
    resolved --> closed
    identified -. "overslaan" .-> resolved
```

Het model `IncidentState` heeft `name`, `description`, `color` en `order`, plus drie booleans: `isCreatedState`, `isAcknowledgedState` en `isResolvedState`. Alles wat het product met statussen doet, gaat uit van die booleans en van `order` — nooit van de naam van de status. Daarom kun je **Opgelost** hernoemen naar "Closed" zonder dat er iets breekt: de vlag reist mee met de rij.

Het model `IncidentSeverity` heeft `name`, `description`, `color` en `order`, en verder niets. Er zijn geen vlaggen. Niets in OneUptime behandelt **Kritiek incident** uit zichzelf anders dan **Klein incident** — ernst doet er alleen toe waar je er iets op richt, zoals het criterium **Ernstniveaus van incidenten** van een bereikbaarheidsregel.

Een paar korte regels:

- **Kies de ernst om impact over te brengen** — die staat in de incidentenlijst en op het **Overzicht** van het incident, en is een verplicht veld als je een incident meldt.
- **Kies statussen om je proces vorm te geven** — de responsstappen die je echt doorloopt, in de volgorde waarin je ze doorloopt.
- **Leg geen urgentie vast in statussen** — een status met de naam "Critical" roept niemand op. Dat doet de ernst samen met een bereikbaarheidsregel.

> [!TIP]
> Beide lijsten worden aangemaakt als je project wordt aangemaakt, en beide bewerk je onder **Incidenten → Instellingen**. Die sectie van het zijmenu van Incidenten is standaard ingeklapt, dus klap **Instellingen** uit voordat je ernaar gaat zoeken.

## De vooraf aangemaakte statussen

Er worden met het project drie statussen aangemaakt, in deze volgorde. Het aanmaken is idempotent — een status wordt alleen toegevoegd als er nog geen status met die naam bestaat.

| Status           | `order` | Vlag                  | Kleur     | Wat het betekent                                   |
| ---------------- | ------- | --------------------- | --------- | -------------------------------------------------- |
| **Geïdentificeerd**   | `1`     | `isCreatedState`      | `#fd625e` | De status waarin nieuwe incidenten belanden.       |
| **Bevestigd**    | `2`     | `isAcknowledgedState` | `#ffbf53` | Iemand heeft het incident opgepakt.                |
| **Opgelost**     | `3`     | `isResolvedState`     | `#2ab57d` | Het incident is voorbij en telt niet meer als actief. |

> [!NOTE]
> De eerste status heet **Geïdentificeerd**, ook al noemen verschillende beschrijvingen in het product hem nog de status "created". Als een document of tooltip "aanmaakstatus" zegt, bedoelt het de status die `isCreatedState` draagt — in een nieuw project is dat **Geïdentificeerd**.

## Wat elke statusvlag werkelijk doet

| Vlag                  | Doel                                                                                                                                                                                                 |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `isCreatedState`      | De status die een incident krijgt als niemand er een koos — tenzij het project met de hand gemelde incidenten al bevestigd laat beginnen en zo'n incident geen bereikbaarheidsbeleid oproept: zie [Met de hand gemelde incidenten](#met-de-hand-gemelde-incidenten). Draagt geen enkele status in het project deze vlag, dan mislukt het aanmaken van een incident met een fout die je vraagt vanuit de instellingen een aanmaakstatus voor incidenten toe te voegen. |
| `isAcknowledgedState` | Markeert de bevestigde status van het project: de status waarnaar **Bevestigen** een incident verplaatst en waarnaar de statistiektegel voor bevestiging is genoemd. Een incident in die status, in een latere status, of opgelost, is bevestigd — **Bevestigen** wordt er niet meer voor aangeboden, de bereikbaarheidsdienst stopt met oproepen ervoor, en zijn SLA wordt als beantwoord gemarkeerd. |
| `isResolvedState`     | Markeert de opgeloste status van het project: de status waarnaar **Oplossen** een incident verplaatst en die de statistiektegel voor oplossing toont. Een incident in die status, of in een latere status, is opgelost — het verdwijnt uit **Actieve incidenten** en uit het actieve deel van een statuspagina, en zijn SLA wordt als opgelost gemarkeerd. |

Een project heeft één status met elke vlag. De drie statussen met een vlag dragen op de instellingenpagina het label **Ingebouwd**; beweeg er met de muis over (of ga er met Tab naartoe) om te lezen wat OneUptime met de status doet. Ze kunnen worden hernoemd, een andere kleur krijgen en worden gesleept, maar:

- **Ze houden hun volgorde.** De aanmaakstatus komt vóór de bevestigde status, en de bevestigde vóór de opgeloste. Een sleepbeweging die dat zou breken — **Opgelost** boven **Bevestigd** bijvoorbeeld — wordt geweigerd, de rijen gaan terug en de pagina zegt waarom.
- **Ze kunnen niet worden verwijderd.** Hun **Verwijderen** blijft in het menu van de rij staan, vergrendeld, met de reden. Een bulkverwijdering slaat ze over en noemt ze als niet verwijderd. Ook de API weigert de laatste aanmaak-, bevestigde of opgeloste status van een project te verwijderen.
- **Ze houden hun vlag, en geen andere status krijgt hem.** Een wijziging via de API, Terraform of een workflow die de vlag zou weghalen, of hem ook aan een andere status zou geven, wordt geweigerd, met de reden: hernoem in plaats daarvan de status met de vlag. In een project dat van eerder twee statussen met dezelfde vlag heeft, telt de eerste in de volgorde. Beide kunnen nog steeds worden hernoemd, een andere kleur krijgen en worden verplaatst, en bij een van de twee kan de vlag worden weggehaald.

Omdat de interface statusnamen dynamisch leest, verandert het hernoemen van een status wat je overal ziet — de statistiektegels (**Bevestigd na** en **Opgelost na** met de vooraf aangemaakte namen), de bevestiging **Incident markeren als …** van een eigen status en het label in de incidentenlijst volgen allemaal de naam die je de rij gaf.

## Met de hand gemelde incidenten

Elk nieuw incident begint in je aanmaakstatus en wacht daar tot het wordt bevestigd. Meld je er zelf een, dan ben jij meestal degene die reageert: je wordt de Incident Commander ervan zodra je het meldt, en bevestigen kost je dan nog maar één klik. Een project kan die incidenten in plaats daarvan al bevestigd laten beginnen.

:::steps
1. Open **Incidenten → Instellingen → Statussen en ernst → Status incident** (`/dashboard/{projectId}/incidents/settings/state`).
2. Zet onder de lijst met statussen **Handmatig gemelde incidenten als bevestigd starten** aan. Hij wordt opgeslagen zodra je hem omzet.
:::

Hij staat in elk project uit tot je hem aanzet, dus een upgrade verandert nooit wie er wordt opgeroepen. Alleen Projecteigenaars en Projectbeheerders kunnen hem wijzigen; voor alle anderen is de schakelaar vergrendeld en zegt hij welke machtiging hij nodig heeft.

Zolang hij aanstaat, begint een met de hand gemeld incident — met **Incident melden**, waar je het ook opent, of met het incidentformulier in Slack of Microsoft Teams — in je bevestigde status als aan allebei deze voorwaarden is voldaan:

- **Er is geen status voor gekozen**, niet door jou en niet door het sjabloon waaruit het wordt gemeld. Een gekozen status wint, zoals altijd.
- **Het roept geen bereikbaarheidsbeleid op**, niet een dat jij kiest en niet een van zijn sjabloon. Kies je een beleid, dan begint het incident in je aanmaakstatus, zoals voorheen, zodat het beleid zijn mensen oproept.

Omdat het bevestigd begint, roept het niemand op: zoals bij elk incident dat [al bevestigd wordt gemeld](/docs/incidents/declaring-incidents#al-bevestigd-of-opgelost-gemeld), wordt er geen bereikbaarheidsbeleid uitgevoerd, zelfs geen beleid dat een bereikbaarheidsregel toevoegt. Zijn SLA begint al als beantwoord, en zijn tijd tot bevestiging is nul, wat meetelt in je MTTA.

**Incident melden** zegt dat al voordat je meldt: onder **Initiële status**, onder **Bereikbaarheidsbeleid** zolang er geen is gekozen, en in de samenvatting, die dan altijd **Initiële status** noemt. Het vult **Initiële status** nooit voor je in: een status die daar is gekozen, wint, dus het bereikbaarheidsbeleid dat je in de laatste stap kiest, zou dan niemand oproepen. Slack en Microsoft Teams zeggen het onder hun bereikbaarheidsbeleid en in het bericht dat het incident bevestigt.

Incidenten die niemand met de hand meldt — geopend door monitoren of incidentregels van waarschuwingen, via de API, Terraform, workflows of formulieren, vanuit een beveiligingszaak of door OneUptime AI — beginnen in je aanmaakstatus, zoals voorheen. Via de API is de schakelaar het veld `startIncidentsDeclaredByHandAcknowledged` van het project.

## Eigen statussen toevoegen

Een status die je toevoegt, is een stap in je respons die de drie vooraf aangemaakte statussen niet noemen: "Investigating", "Mitigated", "Monitoring", "Closed".

:::steps
### Open de statuslijst

Ga naar **Incidenten → Instellingen → Statussen en ernst → Status incident**. De kaart **Incidentstatussen** toont je statussen in hun volgorde, één rij per status: een greep om hem aan te slepen, zijn kleur en naam, waarvoor een incident erin **Telt als**, en zijn beschrijving. De zin onder de titel zegt het duidelijk: incidenten gaan in deze lijst alleen omlaag.

### Maak de status aan

Klik op **Status incident aanmaken**, in de kop van de kaart, en vul het formulier in (velden hieronder). De nieuwe status wordt **net boven de opgeloste status** toegevoegd — waar de meeste statussen thuishoren, en nooit eronder, waar hij stilletjes als opgelost zou tellen.

### Sleep hem op zijn plek

Sleep een rij aan zijn greep om hem te verplaatsen. De nieuwe volgorde wordt opgeslagen zodra je loslaat; er is geen volgordenummer om te typen. Met het toetsenbord zet je de focus op de greep, druk je op de spatiebalk, verplaats je met de pijltjestoetsen en druk je opnieuw op de spatiebalk. De kolom **Telt als** werkt zich bij zodra je de rij loslaat.
:::

**Bewerken** opent hetzelfde formulier als aanmaken. De ID van de status staat onder **ID weergeven** in het menu van de rij.

| Veld             | Verplicht | Wat het doet                                                                                                                                                                                                                                                      |
| ---------------- | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Naam**         | Ja        | Minstens twee tekens. De voorbeeldtekst stelt zoiets voor als "Investigating".                                                                                                                                                                                    |
| **Beschrijving** | Nee       | Vrije tekst die uitlegt wanneer een incident in deze status staat.                                                                                                                                                                                                |
| **Kleur**        | Ja        | Al gekozen als het formulier opent: een kleur die nog geen van de statussen in de lijst gebruikt, zodat een nieuwe status nooit hetzelfde rood krijgt als die erboven. Kies een andere uit de rij benoemde kleuren (Rood, Oranje, Limoen, Groen, Blauwgroen, Blauw, Indigo, Paars, Magenta, Roze), of gebruik **Aangepaste kleur** voor een exacte huisstijlkleur zoals `#fd625e`. |
| **Alleen voor incidenten met deze labels** | Nee | Onder **Meer velden**, bij een status die je hebt toegevoegd. Met labels wordt de status alleen aangeboden bij incidenten die er een van hebben; leeg bij elk incident. Zie [Een status tot sommige incidenten beperken](#een-status-tot-sommige-incidenten-beperken). |

De kleur kleurt het label van de status en de stip vóór zijn naam in elke statuskiezer: de meld- en sjabloonformulieren, de bulkactie **Status wijzigen**, het statusmenu in de kop, en de voorwaarden van regels en filters. Elk van die kiezers toont de statussen in de volgorde waarin deze pagina ze zet.

De drie vlaggen kun je niet met dit formulier instellen — die horen bij de vooraf aangemaakte rijen. Een status die je toevoegt, is dus een status zonder vlag, wat drie gevolgen heeft om rekening mee te houden:

- **Waar hij staat, bepaalt waarvoor hij telt.** De kolom **Telt als** toont het, en verandert terwijl je sleept: boven de bevestigde status is een incident erin **Niet bevestigd**; vanaf de bevestigde status omlaag telt het als **Bevestigd**, dus het bereikbaarheidsbeleid stopt met escaleren; vanaf de opgeloste status omlaag telt het als **Opgelost**, dus statuspagina's tonen het niet meer als actief.
- **Boven de opgeloste status houdt hij het incident actief.** **Actieve incidenten** bevat de incidenten waarvan de huidige status boven de opgeloste status staat, dus een status die je daar toevoegt, houdt het incident in de actieve lijst en in de teller in de zijbalk. Een status die onder de opgeloste status is gesleept, telt overal als opgelost — in de actieve lijsten, op statuspagina's, bij herinneringen en voor de SLA — en een incident er vanuit **Opgelost** in zetten is geen tweede keer oplossen.
- **Je zet een incident erin via de kop.** Zodra een incident is bevestigd, is de hoofdknop in de kop de volgende status in je volgorde: een eigen status boven de opgeloste verschijnt als **Markeren als `<state name>`**, met **Oplossen** ernaast. De pijl op de hoofdknop toont elke andere status na de huidige, onder **Status wijzigen naar**. De bevestiging heet **Incident markeren als `<state name>`**, met een verzendknop **Markeren als `<state name>`**.

> [!TIP]
> Een gangbare vorm is een mitigatiestap tussen de bevestigde en de opgeloste status — maak "Mitigated" aan en hij komt net boven **Opgelost** terecht, na **Bevestigd**, en telt als bevestigd. Voor een triagestap voordat iemand het incident heeft bevestigd, sleep je hem boven **Bevestigd**.

> [!NOTE]
> In OneUptime Cloud vraagt het toevoegen of wijzigen van incidentstatussen en ernstniveaus het abonnement **Growth** of hoger. Elk abonnement kan ze lezen, gebruiken en toegevoegde verwijderen.

## Een status tot sommige incidenten beperken

Sommige stappen horen bij één soort incident: "Toezichthouder geïnformeerd" betekent iets bij een datalek, en niets bij een trage pagina. Geef zo'n status een label, en hij wordt alleen aangeboden bij incidenten die dat label hebben.

:::steps
### De incidenten labelen

Wie het incident meldt, kan het label kiezen, of een regel voegt het toe: onder **Incidenten → Regels → Labelregels** kan een regel letten op de titel van een incident, de ernst, de monitoren, hun labels of hun **Monitortype**. Zie [Label- en eigenaarsregels](/docs/configuration/label-and-owner-rules).

### De status het label geven

Ga naar **Incidenten → Instellingen → Statussen en ernst → Status incident** en bewerk de status. Kies onder **Meer velden** het label bij **Alleen voor incidenten met deze labels**; van meerdere labels heeft een incident er maar één nodig. De lijst toont nu de kolom **Aangeboden bij** met de labels van elke status, of **Alle incidenten** bij een status zonder label.
:::

Bij een incident zonder het label wordt de status niet meer aangeboden: niet door de knoppen en de voortgangsbalk op zijn pagina, niet door **Status wijzigen** in de lijst, niet op zijn tijdlijn, en ook niet in Slack, Microsoft Teams, Mattermost of de mobiele app. Een bulkwijziging laat zo'n incident zoals het is en zegt waarom. Als je een incident meldt, biedt **Initiële status** de status aan zodra je het label hebt gekozen.

- **De ingebouwde statussen zijn er voor elk incident.** Bevestigen en oplossen, met de hand of automatisch, werken vanuit elke status.
- **Een incident blijft in de status waarin het staat**, ook als het het label verliest, en gaat van daaruit verder.
- **Filters tonen nog steeds elke status**, zodat je de incidenten in elk ervan kunt vinden.
- **Een episode gaat uit van haar eigen labels**, die een regel op het tabblad **Episoderegels** kan toevoegen. Haar incidenten gaan met haar mee, welke labels ze ook hebben.
- **Verwijder je het label**, dan verdwijnt het ook van de status. Een status die zonder labels achterblijft, wordt weer bij elk incident aangeboden.
- **Labels bepalen wat er wordt aangeboden, niet wat er is toegestaan.** De API, Terraform en workflows kunnen een incident naar elke latere status zetten. In de API zijn de labels het veld `onlyForLabels` van de status.

## De volgorde is een echte beperking, geen weergavevoorkeur

De volgorde wordt afgedwongen wanneer een statuswijziging wordt geschreven, niet alleen wanneer de lijst wordt getekend. Eén regel geldt voor elke statuswijziging van een incident, een waarschuwing, een incident- of waarschuwingsepisode en een onderhoudsgebeurtenis, wie of wat de wijziging ook doorvoert — het dashboard, Slack, Microsoft Teams, de API, Terraform, een workflow of OneUptime zelf — en of die nu wordt verstuurd als rij op de statustijdlijn van het record of als update van zijn huidige status:

- **Overgangen terug worden geweigerd.** Een incident naar een status verplaatsen die eerder in de volgorde staat dan zijn huidige status, mislukt met een fout die beide statussen noemt: "Incident cannot transition to Acknowledged state from Resolved state because Acknowledged is before Resolved in the order of incident states." Voor een episode geldt dezelfde regel als voor de incidenten die ze groepeert, met een eigen foutmelding ("Episode cannot transition to …"), dus een opgeloste episode wordt niet teruggezet naar een eerdere status — en via haar ook haar incidenten niet. Een update die een record zou terugzetten, wordt geweigerd voordat er iets wordt opgeslagen.
- **De huidige status opnieuw kiezen wordt geweigerd.** Een incident in de status zetten waarin het al staat, mislukt met "Incident state cannot be same as previous state."
- **Een rij met een eerdere datum moet tussen haar buren passen.** Een tijdlijnrij invoegen wordt ook geweigerd wanneer de rij erna dezelfde status heeft, of een die eerder in de volgorde staat. Een status die al voorbij was toen je hem toevoegde, hoort alleen bij de geschiedenis: eigenaren en statuspagina-abonnees krijgen er geen bericht over, en de feed en de kanalen zeggen dat hij aan de geschiedenis is toegevoegd, en van wanneer tot wanneer hij gold.
- **De knoppen in de kop volgen de positie van de statussen met een vlag in de volgorde.** **Bevestigen** en **Oplossen** worden aangeboden op basis van waar de huidige status in de gesorteerde lijst staat. Een eigen status die *na* de opgeloste status staat, toont nooit een knop **Oplossen**, omdat een incident erin al als opgelost telt. Het statusmenu in de kop en het formulier voor een statuswijziging in Slack en Microsoft Teams bieden alleen de statussen na de huidige aan; voor een record in de laatste status van de lijst zeggen Slack en Teams "There is no later state to move this incident to." in plaats van een leeg formulier te openen.

Zet een status die je toevoegt dus waar een incident er echt doorheen zou gaan. Hem verkeerd ordenen ziet er niet alleen vreemd uit — het maakt overgangen onmogelijk. Een status later in de volgorde zetten verandert waarvoor de incidenten die er al in staan tellen, op het moment dat je hem loslaat.

Een episode verplaatst haar incidenten alleen naar waar ze heen kunnen. Wanneer een episode van status verandert, gaat elk van haar incidenten alleen mee als de eigen volgorde van het incident die stap toelaat: een incident dat al in die status staat, of er voorbij is — op zichzelf opgelost, of in een eigen status na de opgeloste status — blijft waar het is. De verplaatsing van elk incident staat in zijn eigen tijdlijn en feed. In Slack en Microsoft Teams zegt de statuswijziging van de episode zelf hoeveel van haar incidenten meebewogen: één bericht, niet één per incident. Een incident met een eigen kanaal hoort daar ook van zijn verplaatsing, zoals wanneer het op zichzelf beweegt. Een kanaal waarin je incidentregels plaatsen en dat niets van de episode hoort, hoort één keer van de incidenten die ze verplaatste, in één bericht dat ze noemt.

Eén stap gaat de lijst weer op: het heropenen door een groeperingsregel. Een regel die is ingesteld om recent opgeloste episodes te heropenen, heropent een opgeloste episode wanneer er binnen zijn venster een overeenkomend incident binnenkomt, en zet de episode terug naar je aanmaakstatus. Dat is een stap van OneUptime zelf — niets wat je verstuurt kan erom vragen — en het heropent de incidenten van de episode niet.

Om een per vergissing ingestelde status te herstellen, verwijder je de rij ervan op de statustijdlijnpagina van het record (zie [De statustijdlijn](#de-statustijdlijn)). Het record gaat terug naar de status van zijn laatste resterende rij; een episode waarvan je de rij verwijdert die haar oploste, is weer open, en haar oplostijd wordt gewist. Is het record dan niet meer bevestigd, dan gaat het oproepen verder waar het was gestopt: elk bereikbaarheidsbeleid roept zijn volgende niveau op, en mensen van wie de regels nog iets te versturen hebben, krijgen dat.

Via de API en Terraform is de volgorde de kolom `order`: lagere getallen komen eerst. Een status die zonder volgorde wordt aangemaakt, komt net boven de opgeloste status. Een getal dat je schrijft, blijft zoals het geschreven is en verplaatst geen andere status, dus een status die door Terraform wordt beheerd, leest het getal terug dat hij kreeg; van twee statussen met hetzelfde getal wordt de oudste eerst getoond. De ingebouwde statussen houden toch hun volgorde: een schrijfactie die er twee op hetzelfde getal of uit hun volgorde zou zetten, wordt geweigerd.

## De vooraf aangemaakte ernstniveaus

Er worden met het project drie ernstniveaus aangemaakt, in deze volgorde, het ernstigste eerst:

| Ernst                 | `order` | Kleur     | Vooraf ingevulde beschrijving                                                                                                                                                             |
| --------------------- | ------- | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Kritiek incident** | `1`     | `#b70400` | Issues causing very high impact to customers. Immediate response is required. Examples include a full outage, or a data breach.                                                          |
| **Belangrijk incident**    | `2`     | `#fd625e` | Issues causing significant impact. Immediate response is usually required. We might have some workarounds that mitigate the impact on customers. Examples include an important sub-system failing. |
| **Klein incident**    | `3`     | `#ffbf53` | Issues with low impact, which can usually be handled within working hours. Most customers are unlikely to notice any problems. Examples include a slight drop in application performance. |

Ernst is verplicht als je een incident meldt, en is verplicht in elke incidentspecificatie in de criteria van een monitor, dus elk incident — met de hand of automatisch — komt er met een binnen. Zie [Een incident melden](/docs/incidents/declaring-incidents) voor het meldproces en [Incident- en waarschuwingstemplates](/docs/monitor/incident-alert-templating) voor de route via monitoren.

## Ernstniveaus bewerken

Ga naar **Incidenten → Instellingen → Statussen en ernst → Ernst van incident**. Dezelfde vorm als de statuspagina — één rij per ernst, het ernstigste eerst, sleep een rij om de rang te wijzigen, **Ernst van incident aanmaken** voegt er een toe aan het eind (de minst ernstige), met **Naam**, **Beschrijving** en **Kleur** op het formulier, de kleur al gekozen zoals op het statusformulier.

De rang doet ertoe overal waar OneUptime ernstniveaus vergelijkt: een episode neemt de ernst van zijn ernstigste incident aan, en Critical en Warning in een aanbeveling voor een monitor komen overeen met je eerste en tweede ernst.

Twee verschillen met statussen:

- **Geen enkele is ingebouwd.** Elke ernst kan worden verwijderd, ook de drie vooraf aangemaakte, zodra geen incident en geen episode haar nog heeft: zie [Een status of ernst archiveren](#een-status-of-ernst-archiveren).
- **Er zijn geen vlaggen om over te nemen, en er is geen "Telt als".** Een nieuwe ernst gedraagt zich precies als de vooraf aangemaakte — het is een label met een kleur en een rang.

Waar ernst meer doet dan beschrijven: onder **Incidenten → Regels → Bereikbaarheidsregels** is het veld **Ernstniveaus van incidenten** van een regel een criterium. **Kritiek incident** daar opnemen is hoe "roep het databaseteam op voor alles wat kritiek is" wordt uitgedrukt — het bereikbaarheidsbeleid zit op de regel, niet op de ernst.

**De ernst van een incident wijzigen** — onder **Bewerken** op de kaart **Incidentdetails** van het incident, via de API of Terraform (`incidentSeverityId`), met een workflow of met de AI-tools — doet dezelfde vier dingen, hoe het ook wordt verstuurd: de incidentfeed krijgt een item **Incident updated** dat de nieuwe ernst noemt, de SLA-deadlines en de SLA-status van het incident worden opnieuw berekend, zijn herinneringsregel wordt opnieuw gezocht, en de incidentstatistieken tellen één ernstwijziging. De ernst opslaan die het incident al heeft, doet geen van deze dingen, dus alleen de titel van een incident bewerken laat zijn SLA-deadlines, herinneringen en aantal ernstwijzigingen zoals ze waren. De ernst van een waarschuwing werkt op dezelfde manier voor haar feeditem en haar herinneringen.

## Een status of ernst archiveren

Archiveer een status of ernst die uw team niet meer moet gebruiken, in plaats van die te verwijderen. Archiveren wijzigt geen enkel incident. Een status verwijderen haalt zijn rijen uit de geschiedenis van elk incident, en een ernst kan niet worden verwijderd zolang incidenten die hebben.

- **Archiveren** staat in het menu **⋯** van de rij. Het vraagt eerst om bevestiging en toont de regels, sjablonen, metingen, monitorcriteria en workflows die zijn ingesteld om de waarde te gebruiken: die blijven hem gebruiken tot u ze wijzigt.
- **De eigen bereikbaarheidsregels van mensen blijven.** Bij een ernst zegt het dialoogvenster ook hoeveel personen er bereikbaarheidsregels voor hebben. Die regels blijven zoals ze zijn, dus incidenten met deze ernst roepen die personen nog steeds op. Op de pagina **Hoe ik bereikbaar ben** van elke persoon staat de gearchiveerde ernst als laatste, gemarkeerd met **Gearchiveerd**: de regels ervan kunnen worden gewijzigd of verwijderd, maar er kunnen geen nieuwe bij.
- **Niemand kan hem nog kiezen.** Het meldformulier, **Status wijzigen**, de kop van het incident, Slack, Microsoft Teams, regels, sjablonen en monitorcriteria laten hem weg. De API, Terraform en MCP weigeren hem, met de naam van de waarde en waar u hem uit het archief haalt.
- **Incidenten behouden hem.** Een incident dat hem heeft, behoudt hem bij elke latere bewerking, de statustijdlijn toont hem nog, en u kunt er nog steeds op filteren.
- **Gearchiveerde waarden staan apart**, in de ingeklapte sectie **Gearchiveerde statussen van incidenten** of **Gearchiveerde ernstniveaus van incidenten** onder de tabel, met wie elke waarde heeft gearchiveerd en wanneer. **Uit het archief halen** zet er een terug zoals hij was.
- **Sommige kunnen niet worden gearchiveerd.** De aangemaakte, bevestigde en opgeloste status, en de laatste niet-gearchiveerde ernst van het project. Hun **Archiveren** is vergrendeld, met de reden.

**Verwijderen** zegt eerst wat het zou doen. Zolang incidenten of episodes de waarde hebben, wordt het verwijderen geweigerd en toont het dialoogvenster ze. Anders toont het wat het verwijderen zou wijzigen en biedt het **In plaats daarvan archiveren** aan. Om er meerdere tegelijk te verwijderen, selecteert u ze en kiest u **Verwijderen** onder **Bulkacties**: het dialoogvenster zegt eerst hetzelfde voor allemaal, de waarden die niet kunnen worden verwijderd, blijven zoals ze zijn, en de rest wordt verwijderd.

## Een incident door zijn statussen bewegen

Er zijn vijf manieren waarop een incident van status verandert:

| Manier              | Waar                                                                                        | Wat het vraagt                                                                                                                                                                                               |
| ------------------- | ------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Knoppen in de kop** | De kop van het incident: **Bevestigen**, **Markeren als `<state name>`** en **Oplossen**, en **Status wijzigen naar** onder de pijl op de hoofdknop | Een korte bevestiging — **Incident bevestigen** of **Incident oplossen** — met **Statuspagina-abonnees op de hoogte stellen** en, ingeklapt onder **Openbare notitie toevoegen**, de optionele **Openbare notitie** met de kiezer **Selecteer notitiesjabloon** (als het project notitiesjablonen heeft). Bij oplossen is ook een optionele hoofdoorzaak ingeklapt onder **Hoofdoorzaak toevoegen**. |
| **Statustijdlijn**  | **Statustijdlijn** in het zijmenu van het incident                                          | Een rij die met de hand wordt toegevoegd, met **Incidentstatus**, **Begint op** en **Statuspagina-abonnees op de hoogte stellen**.                                                                          |
| **Rij in de lijst** | Het menu **⋯** op de rij van een incident in de incidentenlijst: **Bevestigen**, **Oplossen** en **Status wijzigen** | De bevestiging uit de kop, met de naam van het incident. Een incident dat een andere wijziging intussen verder heeft gezet, blijft zoals het is, en het venster zegt waarom. Die vraagt niet om de hoofdoorzaak. |
| **Bulkwijziging**   | **Bevestigen**, **Oplossen** of **Status wijzigen** op een selectie in de incidentenlijst                                   | Eén pagina met de status, **Statuspagina-abonnees op de hoogte stellen** en dezelfde ingeklapte **Openbare notitie toevoegen**.                                                                             |
| **Automatisch**     | Een monitorcriterium, of je eigen code                                                      | Een criterium met **Incident automatisch oplossen** aan lost zijn incident op als niet meer aan het criterium wordt voldaan. De API wijzigt de status door een rij aan te maken op `/api/incident-state-timeline`. |

Staat de huidige status vóór de bevestigde status, dan biedt de kop **Bevestigen** en **Oplossen** aan. Daarna is de hoofdknop de volgende status in je volgorde, met **Oplossen** ernaast, of alleen **Oplossen** als er geen andere status eerst komt. Bevestigen stopt ook elke escalatie van de bereikbaarheidsdienst voor het incident. Wie met zijn rol de status van het incident niet mag wijzigen, ziet de knoppen vergrendeld en geen menu met andere statussen: wijs er een aan en je ziet welke rechten dat zouden toestaan.

Elk van deze manieren schrijft een tijdlijnrij. Een statuswijziging doet ook een paar dingen waar je niet om hoeft te vragen: ze plaatst een item in de incidentfeed, wijst een Incident Commander toe als het incident er nog geen heeft, en werkt de SLA-klok bij. Een opgelost incident heropenen start een nieuw SLA-record vanaf het moment van heropenen.

## Wat bevestigen doet

Een incident is bevestigd vanaf het moment dat het in je bevestigde status komt, in een latere status — een status **Mitigated** of **Investigating** die je onder **Bevestigd** hebt gezet — of in een opgeloste status, via welke van de vijf manieren hierboven ook. De kolom **Telt als** op de instellingenpagina van de statussen toont welke statussen dat zijn. Zodra het bevestigd is:

- **Bevestigen wordt niet meer aangeboden.** Niet in de kop van het incident, niet in de mobiele app (de knop en de veegbeweging), niet in Slack of Microsoft Teams, en niet via `acknowledge_incident` van de OneUptime MCP-server. Het toch bevestigen — vanaf een oproeppagina, Slack of Teams — zet het niet weer omhoog in zijn lijst: het antwoord zegt wie eerder was en wanneer, zoals "Incident INC-2 was already acknowledged by Simon Lee at 6:07 PM."
- **De bereikbaarheidsdienst stopt met oproepen ervoor.** Een responder die zijn oproep bevestigt nadat een collega het incident bevestigde of verder zette, krijgt zijn oproep bevestigd, en het incident blijft waar het is.
- **De SLA wordt als beantwoord gemarkeerd**, bij de eerste zo'n verplaatsing; verder gaan door latere statussen houdt dat tijdstip.
- **De tijd tot bevestiging loopt tot die eerste verplaatsing** — de statistiektegel op het **Overzicht** van het incident, de metriek **Time to Acknowledge**, een meting die eindigt wanneer **Het incident wordt bevestigd**, en de MTTA in de samenvattingen in Slack en Microsoft Teams. Een incident dat rechtstreeks van **Geïdentificeerd** naar **Investigating** ging, werd toen bevestigd; een incident dat meteen werd opgelost, werd bevestigd toen het werd opgelost.
- **Een filter Bevestigd** — op de widget met een incidentenlijst van een dashboard bijvoorbeeld — toont de incidenten in je bevestigde status en in elke latere status, tot aan opgelost.
- **De incidentenlijst zegt wie het bevestigde**, in de kolom **Bevestigd door** of, waar de lijst daar geen plaats voor heeft, onder de status van het incident: wie die eerste verplaatsing deed, vanuit het dashboard, de mobiele app, een oproep, Slack of Microsoft Teams. Een API-sleutel, een workflow of OneUptime zelf wordt als zodanig genoemd. Een incident dat werd opgelost voordat iemand het bevestigde, noemt de persoon die het oploste, of niemand als het geen persoon was, en een dat weer open is, noemt niemand. Het filter **Bevestigd door** boven de lijst vindt de incidenten die één persoon bevestigde.

Waarschuwingen en episodes volgen dezelfde regel, met je waarschuwingsstatussen.

## Wat oplossen doet

Een incident is opgelost wanneer het van een status boven je opgeloste status in de opgeloste status komt, of in een latere status — via welke van de vijf manieren hierboven ook. Elke keer oplossen:

- **Geeft de monitoren vrij die het incident vasthoudt.** Een incident dat open wordt gemeld, houdt zijn monitoren vast: het zette ze in zijn status van **Monitorstatus wijzigen naar**, als het er een noemt, en pauzeerde, als het met de hand werd gemeld met **Bewaking pauzeren** aangevinkt, hun bewaking, behalve op monitoren die tijdens incidenten bewaakt blijven. Een bewerking terwijl het open is — monitoren toevoegen, of die status wijzigen — laat het ze ook vasthouden. Oplossen hervat hun bewaking en zet ze terug op operationeel, tenzij er nog een ander open incident op ze staat, en vanaf dan houdt het incident niets meer vast. Een monitor die een ander open, met de hand gemeld incident nog pauzeert, blijft gepauzeerd; een incident dat sinds het oplossen is heropend, houdt niets vast, dus houdt het niets gepauzeerd. Een incident dat al opgelost wordt gemeld, geeft dus niets vrij, en een tweede keer oplossen na een heropening ook niet: een status die zijn monitoren in de tussentijd kregen — van hun sondes, van onderhoud of met de hand ingesteld — blijft. Zie [Bewaking terwijl een incident open is](/docs/incidents/declaring-incidents#bewaking-terwijl-een-incident-open-is).
- **Markeert de SLA als opgelost** en schrijft, als de postmortem-concepten van OneUptime AI aanstaan, een concept van een postmortem.

Van **Opgelost** verder gaan naar een latere status — **Closed** bijvoorbeeld — is geen tweede keer oplossen: niets hiervan wordt opnieuw uitgevoerd, en er start geen nieuwe SLA. Een incident dat werd gemeld voordat OneUptime dit begon vast te leggen, geeft zijn monitoren bij de volgende keer oplossen vrij, zoals voorheen.

## De hoofdoorzaak invullen bij het oplossen

Wanneer de kop van het incident het oplost, met **Oplossen** of met **Status wijzigen naar** een opgeloste status, klapt de bevestiging een optionele **Hoofdoorzaak** in onder **Hoofdoorzaak toevoegen**: waarom het gebeurde. Wat je daar schrijft, wordt de hoofdoorzaak van het incident, alsof je het op de pagina **Hoofdoorzaak** had ingevuld, en het onderzoek van OneUptime AI naar het incident wordt eraan getoetst (zie [Hoe goed OneUptime AI het doet](/docs/ai/ai-sre#hoe-goed-oneuptime-ai-het-doet)). Laat je het leeg, dan wordt het incident opgelost zoals voorheen en houdt het de hoofdoorzaak die het heeft.

Om hem in te vullen heb je toestemming nodig om het incident te bewerken, naast die om de status te wijzigen: wie die niet heeft, krijgt **Hoofdoorzaak toevoegen** niet aangeboden, en een statuswijziging die zo iemand met een hoofdoorzaak verstuurt, wordt helemaal geweigerd, zodat het incident zijn status houdt. Via de API stuur je hem mee met de rij die je aanmaakt op `/api/incident-state-timeline`, als `writtenRootCause` in `miscDataProps`.

## De statustijdlijn

De pagina **Statustijdlijn** in het zijmenu van het incident is het auditspoor van elke status waarin het incident heeft gestaan. De kaart op die pagina tekent het hele leven van het incident als tijdlijn:

- **De band** toont elke status als een stuk in zijn kleur, zo lang als het incident erin stond, zodat je in één oogopslag ziet hoe het incident verliep. Zolang het incident open is, loopt de band door tot **Nu**; is het opgelost, dan stopt de band kort na de laatste wijziging. Wijs een stuk aan om te zien wanneer het begon en hoe lang het duurde, en klik erop om de wijziging in de lijst te vinden. Wijzigingen die te dicht op elkaar liggen om uit elkaar te houden, worden als één gestreept stuk getekend: klik erop, of sleep over de band, om in te zoomen, en **Zoom herstellen** gaat terug.
- **Boven de band** staat elke status met de tijd die het incident erin doorbracht.
- **Onder de band** staat elke wijziging, de nieuwste eerst, per dag gegroepeerd en in je eigen tijdzone: wanneer ze begon en eindigde, hoe lang ze duurde, wie haar maakte en daaronder **Abonnees van de statuspagina:** of de melding aan de statuspagina voor de wijziging is verstuurd, overgeslagen of nog in behandeling is, met een link **meer details**, en — als het versturen mislukte — een actie **Opnieuw proberen**. **Opnieuw proberen** verstuurt de statuswijziging alleen naar de abonnees die haar nog niet hebben gekregen, tenzij je vraagt om haar opnieuw naar alle abonnees te versturen.

Elke wijziging heeft twee acties:

- **Oorzaak bekijken** — opent een dialoogvenster **Hoofdoorzaak** dat de Markdown toont die met die statuswijziging is vastgelegd.
- **Logboeken bekijken** — opent een dialoogvenster dat uitlegt waarom de status veranderde, met een weergave **Incidentstatuslogboek**. Is de wijziging ouder dan 90 dagen, dan toont de weergave alleen de samenvatting van de controle erachter, tenzij een zelfgehoste server controles langer volledig bewaart: zie [Gegevensbewaring](/docs/telemetry/data-retention).

**Tijdlijn** en **Tabel**, in de kop van de kaart, wisselen tussen de tijdlijn en de tabel die de pagina vroeger was: een rij per wijziging met **Begint op**, **Eindigt op** en **Duur**, filters, opgeslagen weergaven en bulkacties. Je keuze wordt in je browser bewaard, voor elke statustijdlijn. Waarschuwingen, episodes en onderhoudsgebeurtenissen tekenen hun statustijdlijn op dezelfde manier. De **Statustijdlijn** van een monitor en van een netwerklocatie opent in plaats daarvan op de afgelopen maand, gekozen zoals elk ander tijdsbereik, met de periode ervoor en erna één klik verder.

In het dashboard kunnen tijdlijnrijen worden toegevoegd en verwijderd, maar niet bewerkt; een incident houdt altijd minstens één rij. Via de API kan de `startsAt` van een rij worden verbeterd, en elke meting die uit de tijdlijn wordt berekend, volgt mee. De rij ervoor eindigt dan op de nieuwe tijd, die tussen het begin van de rij ervoor en dat van de rij erna moet liggen. Ook de status van een rij kan worden verbeterd, in een die tussen de statussen van de rij ervoor en de rij erna past. De laatste rij houdt haar status, omdat het incident die heeft: verwijder in plaats daarvan die rij.

> [!WARNING]
> De verkeerde rij verwijderen herschrijft de geschiedenis van het incident, dus gebruik het als hulpmiddel om te corrigeren en niet als opruimgewoonte.

## De lijst Actieve incidenten

**Incidenten → Actieve incidenten** is de lijst die je tijdens een dienst in de gaten houdt. De definitie ervan is precies één voorwaarde: de huidige status van het incident staat boven je opgeloste status — de eerste status in de volgorde met de vlag `isResolvedState`. Er wordt verder niets meegewogen — niet de ernst, niet de leeftijd, niet of iemand het heeft bevestigd.

Het item in het zijmenu draagt een rode badge met een teller die dezelfde query gebruikt, dus de badge en de lijst zijn het altijd eens. Is er niets te zien, dan zegt de pagina dat.

Het praktische gevolg: een eigen status die je boven de opgeloste status toevoegt, houdt incidenten in deze lijst — "Mitigated" is niet "klaar" — en een status die je erna plaatst, haalt ze eruit, net als de opgeloste status. Waarschuwingen en episodes volgen dezelfde regel met hun eigen statussen, en de tellers in het zijmenu, de herinneringen, de statuspagina's en de mobiele app lezen hem allemaal.

**Alle projecten**, boven aan deze lijst als je tot meer dan één project behoort, opent hem voor alle projecten waartoe je behoort tegelijk, met het project van elk incident ernaast. De meldingenbel en **Actieve incidenten** in het opdrachtpalet openen hem ook. De incidenten van elk project volgen de eigen statussen van dat project, elk incident opent in zijn eigen project en je ziet wat je in dat project zou kunnen zien: niets uit een project waar je rol geen incidenten mag lezen, of dat single sign-on vereist totdat je je daarmee aanmeldt, en een privé-incident alleen als het van jou of van een van je teams is. **Niet bevestigd** beperkt de lijst tot de incidenten die nog in de aanmaakstatus van hun project staan. **Wacht op u** en **Wacht op anderen** verdelen die naar wie ze moet oppakken, zoals de bel dat doet: zie [Wat de bel telt](/docs/introduction/home#wat-de-bel-telt).

## Statuspagina-abonnees informeren over een statuswijziging

Een statuswijziging kan je statuspagina-abonnees een melding sturen, maar gaat door verschillende poorten. Ze begrijpen bespaart veel speurwerk naar "waarom kreeg niemand een melding".

```mermaid title="Bereikt een statuswijziging de abonnees?"
flowchart TB
    change["Statuswijziging<br/>opgeslagen"] --> box{"Meldingsvakje aan?"}
    box -->|Nee| skipped["Overgeslagen"]
    box -->|Ja| note{"Openbare<br/>notitie<br/>erbij?"}
    note -->|Ja| carried["De notitie<br/>is het<br/>bericht"]
    note -->|Nee| queued["Rij in de<br/>wachtrij"]
    queued --> gates{"Door elke<br/>poort?"}
    gates -->|Nee| reason["Overgeslagen,<br/>reden vastgelegd"]
    gates -->|Ja| sent["Abonnees op<br/>de hoogte<br/>gesteld"]
```

Een melding wordt per tijdlijnrij aangevraagd met **Statuspagina-abonnees op de hoogte stellen** (`shouldStatusPageSubscribersBeNotified`), het selectievakje in het dialoogvenster voor statuswijzigingen en op het handmatige tijdlijnformulier. In het dialoogvenster voor statuswijzigingen begint het uit als het incident werd gemeld zonder abonnees op de hoogte te stellen. Hetzelfde selectievakje bepaalt ook of de openbare notitie in het dialoogvenster iemand iets laat weten. Staat het uit, dan wordt de rij opgeslagen met de status overgeslagen en een uitleg. Staat het aan, dan komt de rij in de wachtrij en pakt een achtergrondtaak hem op — de taak draait elke minuut, dus de bezorging is snel maar niet direct.

**De rij in de wachtrij wordt daarna overgeslagen als een van deze dingen geldt:**

- **De nieuwe status is de aanmaakstatus.** Abonnees kregen al bericht toen het incident werd gemeld, dus de eerste tijdlijnrij verstuurt bewust geen tweede bericht.
- **De status was al voorbij toen hij werd toegevoegd.** Een rij met een eerdere datum waar een latere op volgt, zet alleen de geschiedenis recht: het incident heeft een andere status.
- **Aan het incident hangen geen monitoren.** Zonder middelen is er geen statuspagina om het incident aan te koppelen.
- **Het incident is niet zichtbaar op de statuspagina** (`isVisibleOnStatusPage` staat uit).
- **De statuspagina heeft incidenten uitgezet** (`showIncidentsOnStatusPage` staat uit). Dit geldt per statuspagina — andere pagina's die dezelfde monitor tonen, krijgen nog steeds een melding.
- **De statuspagina valt buiten het bereik van het incident.** Een incident dat met **Beperken tot deze statuspagina's** tot enkele statuspagina's is beperkt, laat alleen die pagina's iets weten van de pagina's die zijn monitoren tonen, en een pagina met **Alleen incidenten tonen die tot deze pagina zijn beperkt** aan krijgt nooit een melding over een incident dat niet tot haar beperkt is. Ook dit geldt per statuspagina. Zie [Eén statuspagina per doelgroep](/docs/status-pages/one-status-page-per-audience).

**Nog één ding dat de uitkomst verandert.** Schrijf je een **Openbare notitie** in het dialoogvenster voor statuswijzigingen (onder **Openbare notitie toevoegen**) of in de bulkactie **Status wijzigen** terwijl **Statuspagina-abonnees op de hoogte stellen** aanstaat, dan wordt de tijdlijnrij als al gemeld gemarkeerd in plaats van in de wachtrij gezet, en zegt het statusbericht dat de notitie de melding droeg. De notitie zelf is wat de abonnees bereikt, dus ze krijgen één bericht in plaats van twee. Een notitie met niets dan spaties wordt niet geplaatst, en de rij komt zoals gewoonlijk in de wachtrij. Statuswijzigingen van gepland onderhoud werken op dezelfde manier. Het gebeurtenistype achter het gewone bericht over een statuswijziging is `Subscriber Incident State Changed`.

**De notitie zegt wat het incident nu is.** Omdat de notitie het enige bericht is, noemt ze op elk kanaal de nieuwe status, zoals het bericht over de statuswijziging dat zou hebben gedaan: het onderwerp van de e-mail luidt `[Resolved Incident] <title>` en de details tonen een rij **Status** in de kleur van de status, de sms zegt `Incident <title> on <status page> is Resolved.`, berichten in Slack en Microsoft Teams bevatten een regel `**Status:** Resolved`, en de payload `IncidentNoteCreated` van de webhook bevat `incidentState` in `data`. Een notitie die op zichzelf wordt geplaatst, houdt haar gewone bericht, en dat geldt ook voor de updatemelding van een bewerking.

**Voor het plaatsen van de notitie is een eigen machtiging nodig.** De status wijzigen en een openbare notitie plaatsen zijn aparte machtigingen (**Create Incident State Timeline** en **Create Incident Status Page Note** in een aangepaste rol; de ingebouwde incident- en projectrollen hebben ze allebei). De status wijzigen vraagt geen machtiging om het incident te bewerken: zie [Een status wijzigen](/docs/permissions/index#een-status-wijzigen). Wie de status van een incident mag wijzigen maar geen openbare notities mag plaatsen, krijgt **Openbare notitie toevoegen** niet aangeboden in het dialoogvenster of in de bulkactie **Status wijzigen**. Een statuswijziging die zo iemand met een notitie via de API verstuurt, wordt in haar geheel geweigerd, met een bericht dat zegt dat de status niet is gewijzigd en waarom, zodat een wijziging nooit wordt vastgelegd als gemeld door een notitie die nooit is geplaatst. Laat je de notitie weg, dan gaat de wijziging door. Waarschuwingen, waarschuwingsepisodes en incidentepisodes bieden bij een statuswijziging in plaats daarvan een privénotitie aan (**Privénotitie toevoegen**), en die werkt op dezelfde manier: voor het plaatsen ervan is de eigen machtiging van de notitie nodig (**Create Alert Internal Note**, **Create Alert Episode Internal Note** of **Create Incident Episode Internal Note** in een aangepaste rol; de ingebouwde waarschuwings-, incident- en projectrollen hebben ze), en een statuswijziging die met een privénotitie wordt verstuurd door iemand zonder die machtiging, wordt in haar geheel geweigerd, zodat de status niet wordt gewijzigd.

**De statuswijziging van een privé-incident draagt een privénotitie.** Een privé-incident krijgt geen openbare notities, dus het dialoogvenster voor de statuswijziging vouwt **Privénotitie toevoegen** in plaats van **Openbare notitie toevoegen**, vraagt niets over abonnees en biedt de notitie aan wie er een privénotitie bij mag plaatsen. De bulkactie **Status wijzigen** voegt haar notitie als privénotitie toe aan elk privé-incident dat ze verplaatst, en stuurt niemand een melding over die incidenten. Een statuswijziging die via de API met een openbare notitie bij een privé-incident wordt verstuurd, wordt in zijn geheel geweigerd: "The state was not changed: it comes with a public note, and this incident is private, so public notes cannot be added to it. Post the note as a private note, or leave it out."

**Verstuurd betekent dat elke abonnee het bericht is gestuurd.** De taak wacht op elk bericht en telt het als verstuurd of mislukt, per statuspagina en kanaal, en het statusbericht van de rij noemt die aantallen. Eén mislukt bericht, of een verzending waarvoor de tijd op was of die werd onderbroken, maakt de rij **Mislukt**. Zie [Abonnees en aankondigingen](/docs/status-pages/subscribers#controleren-wat-er-is-verzonden).

Voor wie deze berichten ontvangt en hoe de sjablonen worden gekozen, zie [Abonnees en aankondigingen](/docs/status-pages/subscribers).

## Een incident van de statuspagina houden

Vier afzonderlijke dingen bepalen of een incident überhaupt op een openbare pagina staat, en alle vier moeten waar zijn:

- **Incidenten weergeven** (`showIncidentsOnStatusPage`) op de statuspagina zelf.
- **Zichtbaar op statuspagina** (`isVisibleOnStatusPage`) op het incident — een schakelaar op de pagina **Instellingen** van het incident. Hij staat standaard aan en staat niet in de meldwizard; een monitorcriterium kan hem instellen met **Incident weergeven op statuspagina**. Een incident dat verborgen wordt gemeld, laat bij het aanmaken geen enkele abonnee iets weten; zet je deze schakelaar later aan, dan biedt het bewerkingsformulier **Abonnees laten weten dat dit incident is aangemaakt** aan. Zie [Een incident melden](/docs/incidents/declaring-incidents).
- **De pagina valt binnen het bereik van het incident.** De pagina toont een van de monitoren van het incident en is, als het incident tot enkele statuspagina's is beperkt, een van die pagina's. Een pagina met **Alleen incidenten tonen die tot deze pagina zijn beperkt** aan toont alleen de incidenten die tot haar beperkt zijn. Zie [Eén statuspagina per doelgroep](/docs/status-pages/one-status-page-per-audience).
- **De huidige status staat boven de opgeloste status.** Dit is wat een incident uit het actieve deel haalt: de query van de statuspagina haalt incidenten op waarvan de huidige status boven je opgeloste status staat, dus de opgeloste status en elke latere status halen het incident eraf. Je archiveert of sluit niets — je lost het op, en het gaat over naar de geschiedenis.

**Privé-incidenten verschijnen nooit.** **Privé-incident** aanzetten verbergt het incident voor elke statuspagina, ongeacht de schakelaars hierboven, en beperkt het tot zijn eigenaren plus Projectbeheerders en Projecteigenaren. Er bereikt ook niets ervan een abonnee van een statuspagina: niet het aanmaken, niet de statuswijzigingen, niet de openbare notities en niet het postmortem. De afbeeldingen in de beschrijving, het postmortem, de aangepaste velden en de openbare notities zijn niet voor iedereen te zien zolang het privé is. Het krijgt ook geen openbare notities: zie [Privé-incidenten krijgen alleen privénotities](/docs/incidents/notes-owners-and-feed#privé-incidenten-krijgen-alleen-privénotities).

De twee schakelaars worden gelijk gehouden, zodat de pagina **Instellingen** van het incident altijd toont wat statuspagina's doen:

- Een incident privé maken zet **Zichtbaar op statuspagina** mee uit.
- **Zichtbaar op statuspagina** aanzetten terwijl het incident privé blijft, laat hem uit. Om een privé-incident te publiceren, zet je **Privé-incident** uit en **Zichtbaar op statuspagina** aan — in één keer opslaan, of na elkaar.

Dit geldt hoe het incident ook wordt geschreven: het dashboard, de API, Terraform, een workflow, een monitor, een incidentsjabloon of een privacyregel. Een waarde die als tekst wordt verstuurd, zoals `"true"`, telt hetzelfde als `true`. Eén schrijfactie op veel incidenten die **Zichtbaar op statuspagina** aanzet — de **Update Many** van een workflow bijvoorbeeld — toont de incidenten die niet privé zijn en laat elk privé-incident verborgen. Elk incident wordt beoordeeld zoals het is wanneer de schrijfactie het bereikt, dus een wijziging van de privacy die op hetzelfde moment binnenkomt, wordt nooit ingehaald: een incident wordt nooit privé en zichtbaar tegelijk opgeslagen. Een incident dat privé wordt aangemaakt, wordt verborgen aangemaakt, en laat geen enkele abonnee weten dat het is aangemaakt.

**Episodes volgen dezelfde regel.** Een privé-incidentepisode is verborgen voor elke statuspagina, wat de schakelaar **Zichtbaar op statuspagina** ervan ook zegt, en de abonnees horen er niets van. Op de pagina **Instellingen** van de episode zegt de schakelaar dat, en blijft hij uit zolang de episode privé is. Een privé-incident brengt zijn episode nooit op een statuspagina: een episode komt alleen op een pagina via incidenten die niet privé zijn.

:::details Upgraden vanaf een versie zonder deze regels
Bij incidenten en episodes die van vóór deze regels privé zijn opgeslagen met **Zichtbaar op statuspagina** nog aan, wordt die schakelaar bij het upgraden uitgezet. Er wordt niemand iets gestuurd. De afbeeldingen die zo'n incident of episode voor iedereen zichtbaar had gemaakt, worden weer privé, tenzij iets wat je statuspagina's tonen ze nog bevat. Dat geldt ook voor de afbeeldingen in openbare notities van incidenten, episodes en onderhoudsgebeurtenissen die je statuspagina's niet tonen, die voorheen voor iedereen zichtbaar bleven.
:::

Hoeveel opgeloste geschiedenis de pagina bewaart, is een instelling van de statuspagina, niet van het incident. Zie [Statuspagina – bronnen en groepen](/docs/status-pages/resources-and-groups) voor hoe monitoren op de pagina bepalen welke incidenten er überhaupt verschijnen.

## Volgende stappen

:::cards
- [Een incident melden](/docs/incidents/declaring-incidents): Kies een beginstatus en een ernst als je meldt.
- [Incidentnotities, eigenaren en feed](/docs/incidents/notes-owners-and-feed): Plaats de openbare notitie die met een statuswijziging meegaat.
- [Incidentinstellingen en automatisering](/docs/incidents/settings): Meet de tijd tussen statussen, en filter op ernst in regels.
- [Abonnees en aankondigingen](/docs/status-pages/subscribers): Wie de berichten krijgt die een statuswijziging verstuurt.
:::
