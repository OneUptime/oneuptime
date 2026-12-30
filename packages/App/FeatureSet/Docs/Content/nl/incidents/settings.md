# Incidentinstellingen en automatisering

De incidentconfiguratie staat onder **Incidenten**, niet onder **Projectinstellingen**: de statussen en ernstniveaus, sjablonen, aangepaste velden, rollen, metingen en nummering, en de regels die op elk nieuw incident werken. Deze pagina is het naslagwerk voor elk van die pagina's, en voor wat er vanzelf draait op het moment dat een incident wordt gemeld.

:::cards
- [Incidentsjablonen](#incidentsjablonen): Meld elke keer hetzelfde soort incident, vooraf ingevuld.
- [Aangepaste velden](#aangepaste-velden): Je eigen velden op elk incident, gevraagd als het wordt gemeld.
- [Metingen](#metingen): De tijd tot bevestigen, oplossen of mitigeren, berekend voor elk incident.
- [Regels](#regels-die-draaien-als-een-incident-wordt-aangemaakt): Eigenaren, labels, oproepen en episodes, automatisch ingesteld.
:::

## Waar de incidentinstellingen staan

Open **Incidenten** vanuit het menu **Producten** in de bovenbalk en klap dan **Instellingen** onderaan het zijmenu uit. **Regels** en **Instellingen** beginnen allebei ingeklapt, dus klap ze uit voordat de pagina's hieronder verschijnen. Alles hier hoort bij het project: sjablonen, rollen, aangepaste velden en regels horen bij één project en gelden voor elk incident dat erin wordt gemeld, op routes die beginnen met `/dashboard/{projectId}/incidents/settings/`.

| Pagina                       | Wat je daar doet                                                                             |
| ---------------------------- | -------------------------------------------------------------------------------------------- |
| **Statussen en ernst** | Incidentstatussen en ernstniveaus toevoegen, hernoemen, opnieuw inkleuren en herschikken, en kiezen of handmatig gemelde incidenten bevestigd beginnen. |
| **Sjablonen en notities** | Beheer incidentsjablonen, notitiesjablonen, goedkeuring van openbare notities, standaardinstellingen voor abonneemeldingen en postmortemsjablonen en -statussen. |
| **Velden en workflow** | Configureer aangepaste velden, incidentrollen, metingen, gedrag van gekoppelde waarschuwingen en episodelidmaatschap. |
| **Nummering**                | De tekst vóór incident- en episodenummers, zoals `INC-` in `INC-42`, en het nummer dat het volgende krijgt. |
| **Gegevensbewaring**         | Hoe lang opgeloste incidenten worden bewaard voordat ze worden verwijderd. Tot je een periode kiest, blijven ze allemaal bewaard. |

Wat OneUptime AI zelf doet, stel je hier niet in: daarvoor is er een eigen sectie, **Incidenten → AI**, op routes die beginnen met `/dashboard/{projectId}/incidents/ai/`. De pagina **Instellingen** daarvan zet het onderzoeken van nieuwe incidenten aan of uit, het automatisch herstellen ervan (uit tot je het aanzet), en het schrijven van concepten voor postmortems, en elke instelling wordt opgeslagen zodra je haar omzet; de AI-regels die beperken welke incidenten worden onderzocht en hersteld, en met welke code-repository's en pull requests, de postmortem-regels die kiezen welke opgeloste incidenten een concept krijgen en welke sjablonen het volgt, en de optionele limieten waaronder AI werkt, zijn ingeklapt onder **Meer instellingen**, en geen ervan geldt tot je het instelt. **Inzichten** en **Activiteit** staan ernaast: wat AI van je incidenten heeft geleerd, en alles wat het deed. Zie [AI SRE](/docs/ai/ai-sre).

**Status incident** en **Ernst van incident** worden uitgebreid behandeld in [Incidentstatussen en ernstniveaus](/docs/incidents/states-and-severities) — de rest van deze pagina gaat verder vanaf **Incident-sjablonen**. Formulieren waarmee mensen buiten je team incidenten melden, zijn een eigen product: zie [Formulieren](/docs/forms/index). Tools die zelf incidenten openen, zoals [Huntress](/docs/integrations/huntress), stel je in als workflows.

Klap **Regels** uit en je krijgt nog negen pagina's: **Groeperingsregels**, **Bereikbaarheidsregels**, **Eigenaarsregels**, **Runbook-regels**, **Privacyregels**, **Labelregels**, **SLA-regels**, **Herinneringsregels** en **Auditlogboeken**: wie een van deze regels heeft gemaakt, gewijzigd of verwijderd, wat er is gewijzigd en wanneer, verwijderde regels inbegrepen. De regels worden verderop behandeld.

## Incidentsjablonen

Een incidentsjabloon is het opgeslagen geraamte van een incident. In plaats van elke keer dat het betalingscluster hapert dezelfde titel, dezelfde lijst met monitoren en hetzelfde bereikbaarheidsbeleid opnieuw te typen, sla je het één keer op en meld je ermee. In OneUptime Cloud vragen incidentsjablonen het abonnement **Growth** of hoger.

:::steps
1. Ga naar **Incidenten → Instellingen → Sjablonen en notities → Incident-sjablonen** (`/dashboard/{projectId}/incidents/settings/templates`). De kaart heet **Incident-sjablonen**.
2. Klik op **Incidentsjabloon aanmaken**. Geef het sjabloon een naam op **Sjablooninformatie** en vul daarna op **Incidentdetails** het incident in dat het meldt: een **Titel**, een **Ernst van incident** en een **Beschrijving**.
3. Druk door de optionele stappen op **Volgende** — de middelen die het treft, de aangepaste velden en het bereikbaarheidsbeleid — en vul in wat elk incident van deze soort gemeen heeft.
4. Klik op de laatste stap op **Incidentsjabloon aanmaken**. Vanaf nu wordt het sjabloon aangeboden door **Maken op basis van sjabloon** in de incidentenlijst.
:::

Het aanmaken leidt je door een wizard van vier stappen, met nog twee stappen als je project aangepaste incidentvelden heeft. Alleen de eerste twee vragen om iets wat je moet beantwoorden: **Volgende** loopt de optionele stappen daarna door, en **Incidentsjabloon aanmaken** staat op de laatste stap.

- **Sjablooninformatie** — **Sjabloonnaam** en **Sjabloonbeschrijving**. Die geven het sjabloon zelf een naam; ze verschijnen nooit op het incident.
- **Incidentdetails** — **Titel**, **Beschrijving** (Markdown) en **Ernst van incident**. Onder **Meer velden**, waarvan de ingeklapte kop de drie noemt en elk toont dat is ingesteld:
  - **Initiële incidentstatus** — de status waarin incidenten die vanuit het sjabloon worden gemeld, beginnen. Hij begint leeg, zoals op het meldformulier, en de opties staan in de volgorde van de statussen. Laat je hem leeg, zoals de voorbeeldtekst zegt, dan beginnen ze in de gebruikelijke beginstatus: de aanmaakstatus van het project, waarin elk nieuw incident begint. Een sjabloon dat met een status is opgeslagen, houdt die.
  - **Eigenaren** — de mensen en teams die eigenaar zijn van incidenten die vanuit het sjabloon worden gemeld. **Eigenaar toevoegen** opent één lijst met beide, dezelfde lijst als de pagina **Eigenaren** van een incident; elke keuze verschijnt als een label dat je kunt verwijderen. Een bestaand sjabloon toont ze op een kaart **Eigenaren**.
  - **Labels** — de labels waarmee incidenten die vanuit het sjabloon worden gemeld, beginnen.
- **Getroffen middelen** — zoals op het meldformulier: **Monitoren**, dan **Monitorstatus wijzigen naar**, dan **Andere getroffen resources** voor de hosts, clusters en services, met **Beperken tot deze statuspagina's** onder **Meer velden**. Een sjabloon vraagt altijd om **Monitorstatus wijzigen naar**, of er nu monitoren zijn gekozen of niet: het geldt ook voor de monitoren die worden gekozen als een incident vanuit het sjabloon wordt gemeld, waar het meldformulier het toont zodra de eerste monitor is gekozen. De kaart **Getroffen resources** van een bestaand sjabloon vraagt op dezelfde manier, en toont de status die het sjabloon kiest, of **Monitoren behouden hun status.** als het er geen kiest. **Beperken tot deze statuspagina's** beperkt incidenten die vanuit het sjabloon worden gemeld tot enkele van de statuspagina's die hun monitoren tonen — een sjabloon `Region East outage` kan de pagina's van de locatie Oost meenemen. Een bestaand sjabloon toont dit op een kaart **Bereik van statuspagina's**, met **Bereik van statuspagina's bewerken**. Zie [Eén statuspagina per doelgroep](/docs/status-pages/one-status-page-per-audience).
- **Aangepaste velden** — alleen als je project aangepaste incidentvelden heeft: de waarden waarmee incidenten die vanuit dit sjabloon worden gemeld, beginnen. Hier wordt elk veld aangeboden, niet alleen de velden waar de stap **Details** naar vraagt, en geen enkel veld is verplicht. Een bestaand sjabloon heeft een kaart **Aangepaste velden** om ze te wijzigen.
- **Aangepaste velden bij aanmaken** — ook alleen als je project aangepaste incidentvelden heeft: naar welke ervan de stap **Details** vraagt als een incident vanuit dit sjabloon wordt gemeld, en welke moeten worden ingevuld. Een bestaand sjabloon heeft een kaart **Aangepaste velden bij aanmaken** om ze te wijzigen. Zie [Aangepaste velden bij aanmaken](#aangepaste-velden-bij-aanmaken).
- **Bereikbaarheid** — **Bereikbaarheidsbeleid**, het beleid dat wordt uitgevoerd als een incident dat vanuit dit sjabloon is aangemaakt, wordt gemeld.

Een paar korte regels:

- De sjablonenlijst toont alleen **Naam** en **Beschrijving**. Rijen kunnen vanuit de lijst niet worden bewerkt of verwijderd — open een sjabloon (`/dashboard/{projectId}/incidents/settings/templates/{modelId}`) om het te wijzigen.
- Iedereen die een sjabloon kan bewerken, kan de details en de getroffen middelen ervan wijzigen, **Initiële incidentstatus** en **Monitorstatus wijzigen naar** inbegrepen: Projecteigenaars, Projectbeheerders en Projectleden, Incidentbeheerders en Incidentleden, en een rol met **Edit Incident Template**.
- Sjablonen ondersteunen import en export in JSON, zodat je er een van het ene project naar het andere kunt verplaatsen.
- Zonder sjablonen zegt de lijst **Nog geen incidentsjablonen** met **Incidentsjabloon aanmaken** er direct onder.
- Ook zonder sjablonen opent **Maken op basis van sjabloon** in de incidentenlijst een dialoogvenster **Geen incidentsjablonen** dat zegt waar sjablonen worden gemaakt, en de knop **Create Template** ervan opent **Incidenten → Instellingen → Sjablonen en notities → Incident-sjablonen**.

### Hoe een sjabloon wordt toegepast

Er zijn twee routes, en ze voegen op dezelfde manier samen.

```mermaid title="Twee manieren waarop een sjabloon een incident bereikt"
flowchart TB
    template["Incidentsjabloon"] --> dashboard["Dashboard: Maken op basis van sjabloon"]
    template --> server["Server: een formulier of een workflowstap"]
    dashboard --> prefill["Vult het meldformulier vooraf in"]
    server --> merge["Vult in wat het verzoek wegliet"]
    prefill --> incident["Nieuw incident"]
    merge --> incident
```

- **In het dashboard** — de knop **Maken op basis van sjabloon** in de incidentenlijst opent een kiezer **Selecteer incidentsjabloon**, en de meldpagina leest het sjabloon uit de queryparameter `incidentTemplateId` en vult het formulier daarna vooraf in met het sjabloon plus de teams en gebruikers die er eigenaar van zijn. De stap **Details** volgt de [aangepaste velden bij aanmaken](#aangepaste-velden-bij-aanmaken) van het sjabloon. De eigenaren worden eigenaar van het incident zonder melding, voordat de Slack- en Microsoft Teams-kanalen van het incident worden aangemaakt, zodat een meldingsregel die vraagt wie eigenaar is van het incident, hen vindt, en een regel die de eigenaren van een incident in een nieuw kanaal uitnodigt, hen ook uitnodigt.
- **Op de server** — een [formulier](/docs/forms/on-submit#het-incidentsjabloon) dat een **Incidentsjabloon** heeft, en de stap **Incident aanmaken (één record)** van een workflow met een gekozen **Incidentsjabloon**, melden het incident op de server vanuit het sjabloon. De stap leest het sjabloon als Projectbeheerder van het project van de workflow, dus een sjabloon uit een ander project, of een dat is verwijderd, wordt geweigerd, en bij een abonnement zonder incidentsjablonen wordt de stap geweigerd met het abonnement dat ervoor nodig is. De eigenaren van het sjabloon worden eigenaar van het incident, zoals in het dashboard. Zie [Een incident melden vanuit een sjabloon](/docs/workflows/components#een-incident-melden-vanuit-een-sjabloon).

Een incident dat op de server wordt gemeld, legt het sjabloon vast in `createdIncidentTemplateId`. Alleen OneUptime zet die kolom, voor een formulier of een workflowstap die een sjabloon noemt: een API-sleutel of een aangemelde gebruiker kan dat niet, en een verzoek dat `createdIncidentTemplateId` meestuurt, wordt geweigerd. Om via de API vanuit een sjabloon te melden, lees je het uit `/api/incident-templates` en stuur je de waarden ervan mee in het verzoek.

> [!IMPORTANT]
> Het belangrijke deel is de samenvoegregel: **een sjabloon vult alleen een veld in dat je niet hebt ingesteld**. Titel, beschrijving, incidenternst, initiële incidentstatus, de monitorstatus achter **Monitorstatus wijzigen naar**, monitoren, hosts, Kubernetes-clusters, Docker-hosts, Podman-hosts, services, bereikbaarheidsbeleid, labels en statuspagina's worden alleen uit het sjabloon gekopieerd als de aanroeper of het formulier niets meegaf. Wat je expliciet instelt, wint altijd, ook een status: een incident dat zijn status noemt, begint daarin en neemt nog steeds al het andere uit het sjabloon, zoals in het dashboard. Waarden van aangepaste velden worden veld voor veld samengevoegd: het sjabloon vult de velden in waarmee het incident zonder waarde werd gemeld, en een waarde die jij instelt — `0`, `false` en `null` inbegrepen — wint van die van het sjabloon.

### Aangepaste velden bij aanmaken

De instellingen van het project bepalen waar de stap **Details** om vraagt als een incident wordt gemeld: **Tonen bij aanmaken** vraagt om een veld, en **Verplicht bij aanmaken** maakt het verplicht. Een sjabloon kan beide wijzigen voor de incidenten die ermee worden gemeld. De kaart **Aangepaste velden bij aanmaken** — en de wizardstap met dezelfde naam — toont elk aangepast incidentveld in zijn **Volgorde**, met één instelling per veld:

| Instelling       | Als een incident vanuit dit sjabloon wordt gemeld                                                                                  |
| ---------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| **Standaard**    | Het veld volgt zijn eigen **Tonen bij aanmaken** en **Verplicht bij aanmaken**. De optie zegt welke, zoals **Standaard (Verplicht)**. |
| **Verplicht**    | De stap **Details** vraagt om het veld, en het moet worden ingevuld. Een ja/nee-veld moet aanstaan.                                |
| **Optioneel**    | De stap vraagt om het veld, en het mag leeg blijven — ook als het project het verplicht stelt.                                     |
| **Verborgen**    | De stap vraagt niet om het veld, ook als het project het toont of verplicht stelt. De eigen waarde van het sjabloon ervoor wordt nog steeds toegepast. |

Op de kaart toont een veld dat het sjabloon op **Verplicht**, **Optioneel** of **Verborgen** zet, onder zijn type ook wat het project ermee doet: **Projectstandaard: Verplicht**, **Projectstandaard: Optioneel** of **Projectstandaard: Niet getoond**. Iedereen die het sjabloon kan zien, ziet dat.

Gebruik het als de incidenten van één sjabloon een antwoord nodig hebben dat andere niet nodig hebben — een klantniveau op een sjabloon `Customer data exposure` bijvoorbeeld — of om een vraag die het project overal stelt, weg te houden uit een sjabloon waar ze niet past.

- **Opgeslagen per sjabloonvariabele.** Elke instelling wordt opgeslagen onder de **Sjabloonvariabele** van het veld, die nooit verandert, dus een veld hernoemen houdt zijn instelling. Een veld dat wordt verwijderd en met dezelfde naam opnieuw wordt aangemaakt, krijgt zijn instelling terug — anders dan de vragen van een formulier, die een veld bij zijn ID noemen, zodat naar een veld dat is verwijderd en opnieuw aangemaakt niet wordt gevraagd tot het opnieuw is toegevoegd.
- **Bewerken en Opslaan lezen ze opnieuw.** **Bewerken** op de kaart leest de velden en de instellingen van het sjabloon opnieuw, met een laadindicator in het dialoogvenster ondertussen, en **Opslaan** leest ze nog eens en schrijft alleen de velden die je erin hebt gewijzigd. Zo blijft een wijziging die een andere beheerder intussen aan andere velden maakte, behouden — ook een instelling die die beheerder gaf aan een veld dat werd aangemaakt terwijl je dialoogvenster openstond — en wordt een wijziging die jij maakte aan een veld dat intussen werd verwijderd, niet geschreven. De kaart toont de velden daarna zoals ze zijn. Kunnen ze niet worden gelezen als je op **Bewerken** drukt, dan zegt het dialoogvenster waarom en biedt het **Opnieuw proberen** aan in plaats van **Opslaan**; druk je op **Opslaan**, dan zegt het waarom, slaat het niets op en houdt het je keuzes.
- **Alleen het dashboard past ze toe.** Net als **Verplicht bij aanmaken** geven de instellingen vorm aan het formulier **Incident melden** en aan niets anders. Incidenten die via de API, door een workflow, een monitor, Slack, Microsoft Teams of AI worden gemeld, zijn er niet aan gebonden, en [formulieren](/docs/forms/building) stellen hun eigen vragen. Zie [Verplicht bij aanmaken wordt alleen door het dashboard gecontroleerd](#verplicht-bij-aanmaken-wordt-alleen-door-het-dashboard-gecontroleerd).
- **Naar een veld dat uit een aangepast monitorveld wordt gekopieerd**, wordt nog steeds niet gevraagd zodra het incident een monitor heeft, wat het sjabloon ook zegt.
- **Iedereen die incidentsjablonen kan bewerken, kan ze wijzigen** — Projectleden en Incidentleden inbegrepen — ook voor een veld dat een Projectbeheerder voor het hele project **Verplicht bij aanmaken** heeft gemaakt. De instellingen voor het hele project zelf vragen een Projecteigenaar, een Projectbeheerder of de machtiging **Edit Incident Custom Field**.
- **Ze reizen mee met het sjabloon.** De JSON-export van een sjabloon bevat ze, en in het project waarin je het importeert, gelden ze voor de velden met dezelfde **Sjabloonvariabele**.

Via de API zijn het de `customFieldSettings` van het sjabloon: een object met de **Sjabloonvariabele** van elk veld als sleutel, met `Required`, `Optional`, `Hidden` of `Default` voor elk veld.

```json title="customFieldSettings"
{
  "customFieldSettings": {
    "impact": "Required",
    "affected_location": "Optional",
    "additional_information": "Hidden"
  }
}
```

Een veld dat niet in de lijst staat, volgt zijn eigen instellingen, zoals bij `Default`. Een verzoek wordt geweigerd met een fout `400` als een sleutel geen geldige **Sjabloonvariabele** is — kleine letters, cijfers en underscores — of een waarde niet een van de vier is. Een sleutel die bij geen enkel veld hoort, blijft behouden, en wordt genegeerd.

## Notitiesjablonen

Notitiesjablonen geven responders kant-en-klare tekst voor incidentupdates, zodat een update van de statuspagina om drie uur 's nachts niet vanaf nul wordt geschreven door iemand die half slaapt. In OneUptime Cloud vragen notitiesjablonen het abonnement **Growth** of hoger.

:::steps
1. Ga naar **Incidenten → Instellingen → Sjablonen en notities → Notitie-sjablonen** (`/dashboard/{projectId}/incidents/settings/note-templates`). De kaart heet **Openbare of privénotitiesjablonen voor incidenten** — één bibliotheek dient voor beide soorten notities.
2. Klik op **Notitiesjabloon voor incidenten aanmaken** en vul de ene pagina in: **Sjabloonnaam** en **Sjabloonbeschrijving**, allebei verplicht, en dan de **Notitie** zelf, in Markdown, verplicht: de tekst waarmee een notitie begint als het sjabloon wordt gekozen.
3. Sla het op. Het sjabloon wordt aangeboden door **Sjablonen** op beide notitiepagina's, en door **Selecteer notitiesjabloon** in de dialoogvensters **Incident bevestigen** en **Incident oplossen**.
:::

Net als bij incidentsjablonen worden rijen aangemaakt en bekeken in plaats van in de lijst bewerkt; open een sjabloon om het te wijzigen.

**Variabelen.** Een notitiesjabloon kan variabelen bevatten die met de waarden van het incident worden ingevuld als het sjabloon wordt gekozen, zodat de schrijver de afgewerkte tekst ziet — en nog kan wijzigen — voordat hij haar plaatst:

| Variabele                           | Ingevuld met                                                       |
| ----------------------------------- | ------------------------------------------------------------------ |
| `{{incident.title}}`                | De titel van het incident.                                         |
| `{{incident.number}}`               | Het nummer, bijvoorbeeld `INC-42` of `#42`.                        |
| `{{incident.severity}}`             | De ernst.                                                          |
| `{{incident.state}}`                | De huidige status.                                                 |
| `{{incident.startedAt}}`            | Wanneer het werd gemeld, in de tijdzone van de schrijver, met de tijdzone erbij. |
| `{{incident.labels}}`               | De labels, gescheiden door komma's.                                |
| `{{incident.affectedStatusPages}}`  | De statuspagina's waarop het verschijnt en die het een melding stuurt, die de schrijver kan zien. |
| `{{incident.customFields.<key>}}`   | De waarde van een aangepast veld, via de **Sjabloonvariabele** van het veld, die de editor **Notitie** onder **Sjabloonvariabelen** toont bij de naam van het veld. |

Aangepaste velden werden vroeger geschreven als `{{customFields.<key>}}`; sjablonen die dat nog gebruiken, worden op dezelfde manier ingevuld. Een variabele die geen waarde heeft, of die niet in de lijst staat, blijft precies zoals ze is geschreven, zodat de schrijver haar kan invullen. Waarden worden als tekst ingevoegd: de titel van een incident kan in de geplaatste notitie geen afbeelding, HTML of link worden waarvan de tekst verbergt waar hij heen gaat, al verschijnt een adres erin nog steeds als link naar dat adres. Een aangepast veld **Opgemaakte tekst (Markdown)** wordt ingevoegd als de Markdown die het is.

> [!IMPORTANT]
> De variabelen voor aangepaste velden, labels en statuspagina's vullen de eigen gegevens van je team in, elk aangepast veld, of het nu is gemarkeerd met **Opnemen in meldingen aan abonnees** of niet, en één bibliotheek dient ook voor openbare notities, die op de statuspagina's van het incident worden getoond en naar hun abonnees worden gemaild. Lees de ingevulde tekst voordat je een openbare notitie plaatst.

**Een variabele invoegen.** Je hoeft de naam van een variabele nooit te typen. De editor **Notitie** biedt de variabelen op drie manieren aan, en elke manier zet de variabele waar de cursor staat:

- **Sjabloonvariabelen**, ingeklapt onder de editor: open het om elke variabele te zien met waarmee ze wordt ingevuld — de aangepaste incidentvelden van het project bij naam — en klik op een variabele.
- **Variabele invoegen**, aan het eind van de werkbalk van de editor: dezelfde lijst, met een zoekvak.
- `{{` typen in de notitie opent de lijst onder de cursor. Typ verder om haar in te perken, kies met de pijltjestoetsen en druk op Enter of Tab om de variabele in te voegen; Escape sluit de lijst.

Dezelfde lijst, knop en `{{` komen mee met de andere sjablonen die variabelen hebben: de notitieherinneringen van een SLA-regel, de titel en de beschrijving van de episode van een groeperingsregel voor incidenten of waarschuwingen, de incident- en waarschuwingsbeschrijving en de herstelnotities van een monitorregel, de sjablonen van een regel voor de verbruikssnelheid van een SLO en de aangepaste meldingssjablonen voor abonnees van een statuspagina.

Notitiesjablonen verschijnen waar je ze echt nodig hebt: de bevestigingsdialoogvensters **Incident bevestigen** en **Incident oplossen** bieden allebei **Selecteer notitiesjabloon** aan boven het veld **Openbare notitie**, ingeklapt onder **Openbare notitie toevoegen**. Zie [Incidentnotities, eigenaren en feed](/docs/incidents/notes-owners-and-feed) voor hoe openbare en privénotities verschillen.

## Goedkeuring van openbare notities

**Goedkeuring van openbare notities** laat openbare notities bij incidenten en incidentepisodes goedkeuren voordat ze worden gepubliceerd, voor de updates die een tweede paar ogen nodig hebben voordat klanten ze lezen. Ze staat in elk project uit tot je haar aanzet.

:::steps
1. Ga naar **Incidenten → Instellingen → Sjablonen en notities → Goedkeuring van openbare notities** (`/dashboard/{projectId}/incidents/settings/public-note-approval`).
2. Klik onder **Wie keurt goed** op **Goedkeuringsstap toevoegen** en kies de **Goedkeurders** van de stap: mensen, teams of allebei, van wie ieder een notitie voor de stap kan goedkeuren. Een **Naam**, zoals Juridisch, is optioneel: notities die op de stap wachten, tonen hem.
3. Zet **Goedkeuring vereisen voordat openbare notities worden gepubliceerd** aan. Vanaf dan wacht een nieuwe openbare notitie, net als een bewerking van een gepubliceerde, tot ze is goedgekeurd.
:::

De meeste projecten hebben één stap nodig. Voeg er nog een toe wanneer een notitie een tweede goedkeuring nodig heeft, bijvoorbeeld van je juridische team na je supportleider. De stappen worden goedgekeurd in de volgorde van de lijst, die je door slepen herschikt, en een notitie wordt gepubliceerd wanneer de laatste haar goedkeurt.

- **Elke stap noemt iemand.** Een stap heeft minstens één persoon of team nodig, en goedkeuring kan pas aan wanneer een stap iemand noemt.
- **De laatste stap blijft zolang goedkeuring aanstaat.** Om hem te verwijderen, zet je eerst goedkeuring uit of voeg je een andere stap toe.
- **Wijzigingen tellen meteen.** Wie mag goedkeuren, wordt gelezen wanneer iemand beslist, en notities die al wachten volgen je wijzigingen. Voeg je stappen toe, verwijder je ze of zet je ze in een andere volgorde, of verander je wie een stap noemt, dan wordt iedereen die een wachtende notitie nu kan goedkeuren en er nog niet naar gevraagd is, gevraagd via zijn meldingsinstellingen, en zo ook wie lid wordt van een team dat de stap noemt waarop een notitie wacht. Niemand wordt twee keer gevraagd naar dezelfde stap van een notitie. Wie van de stap of uit het team ervan wordt gehaald, kan niet meer over de notitie beslissen, en zijn bericht erover in Slack, Microsoft Teams of Mattermost zegt dat. Een notitie houdt de goedkeuringen die ze heeft.
- **Niemand keurt zijn eigen notitie goed, of twee stappen van één notitie.** Wie een notitie ter goedkeuring verstuurde, kan haar niet goedkeuren of afwijzen, en wie een van haar stappen goedkeurde, kan geen andere goedkeuren.
- **Instellen voordat goedkeurders zijn toegevoegd.** Wijs de stap toe aan een apart team (met leesrechten voor incidenten en openbare notities): laat het leeg om alle openbare notities vast te houden tot goedkeurders lid worden, of zet er minstens twee tijdelijke vervangende goedkeurders in en verwijder ze zodra de vaste goedkeurders zijn toegevoegd. Zodra een stap nog geen actieve projectleden heeft (een leeg team, openstaande uitnodigingen of vertrokken leden), krijgt de stap de melding **Nog geen actieve goedkeurders** en waarschuwen de schakelaar, de opsteller en wachtende notities dat notities wachten tot iemand lid wordt.

Alleen Projecteigenaren en Projectbeheerders kunnen deze instellingen wijzigen, en iedereen die de notities leest, ziet wie ze goedkeurt. **Gepland onderhoud → Instellingen → Goedkeuring van openbare notities** is dezelfde pagina voor onderhoudsgebeurtenissen, met een eigen schakelaar en eigen stappen. Wat een notitie doet terwijl ze wacht, en hoe goedkeurders beslissen, staat onder [Goedkeuring van openbare notities](/docs/incidents/notes-owners-and-feed#goedkeuring-van-openbare-notities).

## Meldingen aan abonnees

Wanneer iemand een incident meldt, begint **Statuspagina-abonnees op de hoogte stellen** aangevinkt, zodat abonnees van de statuspagina van het incident horen, tenzij degene die het meldt het vakje uitvinkt. Werkt je team aan een incident voordat iemand buiten het team ervan hoort, laat het vakje dan niet aangevinkt beginnen: ga naar **Incidenten → Instellingen → Sjablonen en notities → Meldingen aan abonnees** (`/dashboard/{projectId}/incidents/settings/subscriber-notifications`) en zet **Statuspagina-abonnees standaard op de hoogte stellen** uit. Hij staat in elk project aan tot je hem uitzet, en wordt opgeslagen zodra je hem omzet. Alleen Projecteigenaars en Projectbeheerders kunnen hem wijzigen; voor alle anderen is de schakelaar vergrendeld en zegt hij welke machtiging hij nodig heeft.

Zolang hij uitstaat, begint het vakje niet aangevinkt op **Nieuw incident melden**, of het incident nu vanuit de incidentenlijst, een sjabloon, een waarschuwing of een monitor wordt gemeld, en de beschrijving zegt dat het in dit project standaard niet aangevinkt is. Abonnees horen er alleen van als degene die meldt het aanvinkt. Op de samenvatting, voordat je verstuurt, staat naast het **Nee** **Wijzigen in Ja**, dat het vakje aanvinkt zonder terug te gaan naar **Getroffen middelen**. Bij een privé-incident, dat geen statuspagina toont, wordt dat niet aangeboden. De schakelaar verandert alleen hoe het vakje begint: het incident legt vast hoe het vakje is gelaten, en een incident dat zonder melding is gemeld, blijft stil, zoals [Een incident melden](/docs/incidents/declaring-incidents) beschrijft.

De incidentformulieren van Slack en Microsoft Teams vragen het ook: hun vakje begint zoals de schakelaar zegt, het incident wordt gemeld zoals het vakje is gelaten, en het bericht dat het bevestigt, zegt of statuspagina-abonnees op de hoogte worden gesteld, met de statuspagina's bij naam, of waarom niet. Een incident dat je door OneUptime AI laat melden, volgt de schakelaar: daar vraagt niets naar abonnees, dus zolang de schakelaar uit staat, wordt het gemeld zonder hen op de hoogte te stellen, en je kunt ze later met een openbare notitie inlichten. Incidenten die op een andere manier ontstaan — door monitoren, of via de API, Terraform of workflows — houden hun eigen `shouldStatusPageSubscribersBeNotifiedOnIncidentCreated`, dat abonnees op de hoogte stelt tenzij het `false` is. Via de API is de schakelaar het veld `notifyStatusPageSubscribersOfNewIncidentsByDefault` van het project.

## Postmortem-sjablonen

Een postmortem-sjabloon is het geraamte van het verslag dat je na een incident maakt — je koppen, je aanwijzingen, je vaste vragen — zodat elke evaluatie in het project dezelfde vorm volgt. In OneUptime Cloud vragen postmortem-sjablonen het abonnement **Growth** of hoger.

:::steps
1. Ga naar **Incidenten → Instellingen → Sjablonen en notities → Postmortem-sjablonen** (`/dashboard/{projectId}/incidents/settings/postmortem-templates`). De kaart heet **Postmortem-sjablonen**.
2. Klik op **Postmortem-sjabloon voor incidenten aanmaken** en vul de ene pagina in: **Sjabloonnaam** en **Sjabloonbeschrijving**, allebei verplicht, en dan **Postmortem-sjabloon**, de tekst zelf, in Markdown, verplicht.
3. Sla het op. De pagina **Postmortem** van elk incident biedt nu **Sjabloon toepassen** aan: in het menu **⋯** van de kaart **Postmortem**, en bij **Beginnen met**, onder het postmortem, zolang het leeg is.
:::

Je past er een toe vanuit het incident, niet vanuit de instellingen. Open een incident, kies **Postmortem** in het zijmenu (`/dashboard/{projectId}/incidents/{incidentId}/postmortem`), en gebruik **Sjabloon toepassen**. Dat opent een dialoogvenster **Postmortemsjabloon toepassen** met een vervolgkeuzelijst **Selecteer sjabloon**; een leeg postmortem krijgt het sjabloon dat je kiest meteen, voor iedereen die eraan schrijft, en je past het aan zoals je eigen woorden. Een geschreven postmortem vraagt het eerst, met **Postmortem vervangen?**, en bewaart wat het zei in de versiegeschiedenis, zodat je het kunt herstellen. Incidentepisodes hebben ook een pagina **Postmortem** en putten uit dezelfde sjablonenbibliotheek: daar opent het sjabloon in het dialoogvenster **Postmortem bewerken**, om aan te passen voordat je opslaat. **Sjabloon toepassen** wordt pas getoond zodra het project een postmortem-sjabloon heeft; is er maar één, dan is dat al gekozen. Een sjabloon verandert alleen wat het postmortem zegt, dus of het op de statuspagina staat, wanneer het werd gepubliceerd en de bijlagen blijven zoals ze waren.

## Postmortem-statussen

Het postmortem van elk incident staat in een van de postmortem-statussen van het project, zodat **Incidenten → Postmortem-analyses** kan tonen welke postmortems nog openstaan. Bewerk ze onder **Incidenten → Instellingen → Sjablonen en notities → Postmortem-statussen** (`/dashboard/{projectId}/incidents/settings/postmortem-statuses`): een nieuw project heeft **Niet gestart**, **Concept**, **Voltooid** en **Niet nodig**, en je voegt je eigen toe, zoals **Ter beoordeling**, met **Postmortem-status aanmaken**. In OneUptime Cloud vraagt het toevoegen of wijzigen van een status het abonnement **Growth** of hoger.

**Niet gestart**, **Concept** en **Voltooid** zijn ingebouwd: OneUptime plaatst postmortems erin terwijl ze worden geschreven en gepubliceerd, dus ze kunnen een andere naam krijgen, maar niet worden verwijderd of gearchiveerd. Waar een status staat, bepaalt of een postmortem erin nog openstaat, getoond onder **Telt als**. Zie [Postmortem-analyses](/docs/incidents/postmortems#bijhouden-hoe-ver-elk-postmortem-is).

## Aangepaste velden

Met aangepaste velden neem je je eigen metadata mee op elk incident — de naam van een interne service, de referentie van een wijzigingsticket, een klantniveau — en stel je elke keer dat een incident wordt gemeld dezelfde vragen, zoals de impact en wanneer het naar verwachting is opgelost. In OneUptime Cloud vragen aangepaste velden het abonnement **Growth** of hoger.

:::steps
1. Ga naar **Incidenten → Instellingen → Velden en workflow → Aangepaste velden** (`/dashboard/{projectId}/incidents/settings/custom-fields`). De pagina heet **Aangepaste incidentvelden** en toont de velden in hun **Volgorde**, elk alleen met zijn **Veldnaam** en **Veldtype**.
2. Klik op **Aangepast veld voor incidenten aanmaken** en vul de **Veldnaam**, de **Veldbeschrijving** en het **Veldtype** in — en, voor een type vervolgkeuzelijst, de opties, direct onder het type.
3. Om bij elke melding van een incident om het veld te vragen, open je **Meer velden** en zet je **Tonen bij aanmaken** aan, en **Verplicht bij aanmaken** als het moet worden beantwoord.
4. Sla het op en sleep de rij daarna aan haar greep naar waar het veld moet staan. **Bewerken** op de rij van een veld opent de rest van de instellingen ervan.
:::

Een veld aanmaken vraagt om de **Veldnaam**, de **Veldbeschrijving** en het **Veldtype** op één pagina — en, voor een type vervolgkeuzelijst, de opties, direct onder het type. De waarden van een nieuw veld worden getypt. Al het andere staat onder **Meer velden**, dat ingeklapt begint, of je nu een veld aanmaakt of bewerkt; ingeklapt noemt de kop wat erin zit en toont hij wat is ingesteld. Om een veld te maken dat zijn waarde uit een aangepast monitorveld kopieert, open je het menu **Meer** (**⋯**) naast **Aangepast veld voor incidenten aanmaken** en kies je **Gekoppeld aangepast veld aanmaken** — zie [Velden die uit een monitor worden gekopieerd](#velden-die-uit-een-monitor-worden-gekopieerd).

Elke definitie heeft:

- **Veldnaam** — verplicht, minstens twee tekens. De voorbeeldtekst stelt een naam in de vorm van een slug voor, zoals `internal-service`.
- **Veldbeschrijving** — optioneel.
- **Veldtype** — verplicht. Dit bepaalt hoe gegevens worden ingevoerd; de typen staan hieronder. Typen vervolgkeuzelijst hebben ook hun opties nodig.
- **Vervolgkeuzeopties** — de waarden die in de vervolgkeuzelijst verschijnen, elk met een optionele kleur: de kleine knop naast een optie toont haar kleur en opent dezelfde benoemde kleuren als elk ander kleurveld, met **Geen kleur** eerst en **Aangepaste kleur** voor een exacte code. Sleep een optie aan de greep aan het begin van haar rij om te wijzigen waar ze staat. Opties kunnen worden toegevoegd, hernoemd en weggehaald nadat incidenten waarden hebben; zie [De opties van een vervolgkeuzelijst wijzigen](#de-opties-van-een-vervolgkeuzelijst-wijzigen).
- **Volgorde** — waar het veld staat tussen de aangepaste velden van het incident: op de pagina **Aangepaste velden** van het incident, in de stap **Details** en in berichten aan abonnees. Er is geen getal om te typen: sleep een veld aan de greep aan het begin van zijn rij om het omhoog of omlaag te verplaatsen, en een nieuw veld wordt aan het eind toegevoegd. Slepen staat uit zolang een filter of zoekopdracht de lijst inperkt.
- **Tonen bij aanmaken** — onder **Meer velden**. Vraagt om het veld in de stap **Details** als een incident vanuit het dashboard wordt gemeld (zie [Een incident melden](/docs/incidents/declaring-incidents)). Een incidentsjabloon kan elk veld een beginwaarde geven, of het nu bij aanmaken wordt getoond of niet, en kan om een veld vragen of het weglaten voor de incidenten die ermee worden gemeld — zie [Aangepaste velden bij aanmaken](#aangepaste-velden-bij-aanmaken). [Formulieren](/docs/forms/building#aangepaste-velden) volgen dit niet: een formulier vraagt alleen naar de velden die eraan zijn toegevoegd.
- **Verplicht bij aanmaken** — onder **Meer velden**, aangeboden zodra **Tonen bij aanmaken** aanstaat. De stap **Details** laat je het incident pas melden als het veld is ingevuld, en een veld **Booleaans** moet aanstaan. Het dashboard is de enige plek waar dit wordt gecontroleerd; zie [Verplicht bij aanmaken wordt alleen door het dashboard gecontroleerd](#verplicht-bij-aanmaken-wordt-alleen-door-het-dashboard-gecontroleerd).
- **Opnemen in meldingen aan abonnees** — onder **Meer velden**. Stuurt het veld en zijn waarde mee naar de abonnees van de statuspagina met de berichten van het incident: de standaardberichten per e-mail, in Slack en in Microsoft Teams en de webhooks, maar niet per sms. Abonnees staan meestal buiten je team, dus zet dit alleen aan voor velden die veilig gedeeld kunnen worden. Zie [Abonnees en aankondigingen](/docs/status-pages/subscribers#incidenten).
- **Sjabloonvariabele** — de sleutel waarmee een sjabloon het veld bereikt, `{{incident.customFields.<key>}}`, in notitiesjablonen en aangepaste meldingssjablonen voor abonnees. Hij wordt gevormd uit de naam van het veld als het veld wordt aangemaakt — kleine letters, cijfers en underscores, dus `Expected Resolution` wordt `expected_resolution`, met `_2`, `_3` enzovoort erachter als een ander veld de sleutel al heeft — en verandert niet als het veld wordt hernoemd. Niemand stelt hem met de hand in: de API negeert een waarde die ervoor wordt meegestuurd. Sjablonen die zijn geschreven met de oudere `{{customFields.<key>}}` blijven werken. Je hoeft hem nooit op te zoeken: de editors die hem invoegen — de **Notitie** van een notitiesjabloon en de aangepaste meldingssjablonen voor abonnees van een statuspagina voor incidentgebeurtenissen — tonen de variabele van elk veld onder **Sjabloonvariabelen**, bij de naam van het veld. Het formulier **Bewerken** van een veld toont hem ook, alleen-lezen, onderaan **Meer velden**, met een knop die hem kopieert.

**Volgorde**, **Tonen bij aanmaken**, **Verplicht bij aanmaken**, **Opnemen in meldingen aan abonnees** en **Sjabloonvariabele** bestaan alleen bij aangepaste incidentvelden. De aangepaste velden van monitoren, waarschuwingen, onderhoudsgebeurtenissen en de andere middelen hebben ze niet.

Definities staan in een eigen model; de waarden staan op het incident zelf, in de kolom `customFields`. Op een afzonderlijk incident vul je ze in vanuit **Aangepaste velden** in het zijmenu van het incident (`/dashboard/{projectId}/incidents/{incidentId}/custom-fields`), waar de velden in hun **Volgorde** staan. Incidentsjablonen houden waarden voor dezelfde velden bij in hun eigen `customFields`.

**Eén leemte die het weten waard is.** Definities van aangepaste incidentvelden zijn het enige deel van de incidentfamilie zonder workflow-triggers — zie de sectie over workflows hieronder.

### Veldtypen

| Veldtype                                   | Ingevoerd als                                         | Goed voor                                          |
| ------------------------------------------ | ----------------------------------------------------- | -------------------------------------------------- |
| **Tekst**                                  | Eén regel tekst                                       | De referentie van een wijzigingsticket, de naam van een interne service |
| **Nummer**                                 | Een getal                                             | Geschatte duur in minuten, getroffen gebruikers    |
| **Booleaans**                              | Een ja/nee-schakelaar                                 | Een bevestiging, "klantgericht"                    |
| **Vervolgkeuzelijst (enkele keuze)**       | Eén optie uit een lijst                               | Impact, regio                                      |
| **Vervolgkeuzelijst (meerdere keuzes)**    | Meerdere opties uit een lijst                         | Getroffen systemen                                 |
| **Datum**                                  | Een datum                                             | De datum waarop een contract wordt verlengd        |
| **Datum en tijd**                          | Een datum en een tijdstip                             | Verwachte oplossing                                |
| **Lange tekst**                            | Meerdere regels platte tekst                          | Getroffen gebruikers of systemen, aanvullende informatie |
| **Opgemaakte tekst (Markdown)**            | Opgemaakte tekst, in de Markdown-editor met zijn visuele modus | Een workaround met links en lijsten        |
| **Bestand** | Eén bestand, op het veld neergezet of gekozen | Een ondertekend wijzigingsverzoek, een schermafbeelding |
| **Meerdere bestanden** | Tot 10 bestanden | Schermafbeeldingen, logs en pakketopnames |

**Lange tekst** en **Opgemaakte tekst (Markdown)** zijn beschikbaar voor de aangepaste velden van elk middel, niet alleen voor incidenten. Een waarde in opgemaakte tekst wordt opgeslagen als de Markdown waarin ze is geschreven. Er is geen type keuzerondjes of groep selectievakjes: gebruik een **Vervolgkeuzelijst (enkele keuze)**, een **Vervolgkeuzelijst (meerdere keuzes)** of een **Booleaans**.

### Bestandsvelden

Een veld **Bestand** bevat één bestand en een veld **Meerdere bestanden** tot 10. Zet op de pagina **Aangepaste velden** van het incident bestanden op het veld neer, of klik erop om ze te kiezen: **Vervangen** wisselt het bestand in een veld **Bestand**, en **Verwijderen** haalt een bestand weg. De pagina toont elk bestand met zijn naam en grootte, en een klik erop downloadt het. De aangepaste velden van elke andere resource nemen bestanden op dezelfde manier aan.

| Wat | Limiet |
| --- | --- |
| Eén bestand | 10 MB |
| Een veld **Meerdere bestanden** | 10 bestanden, samen 50 MB |
| Soorten bestanden | PDF-, Word-, RTF-, Excel-, PowerPoint- en OpenDocument-bestanden, afbeeldingen (PNG, JPEG, GIF, WebP, BMP, TIFF, AVIF en HEIC), platte tekst, Markdown-, CSV- en JSON-bestanden, ZIP-archieven en pakketopnames |

- **Gecontroleerd op wat het bevat.** Een bestand moet bevatten wat zijn type zegt, dus een webpagina die is hernoemd naar `report.pdf` wordt geweigerd. SVG-afbeeldingen worden niet aangenomen, omdat ze scripts kunnen bevatten.
- **Alleen bestanden van je project.** Een veld neemt alleen bestanden aan die in het eigen project van het incident zijn geüpload.
- **Gedownload, nooit in de pagina geopend.** Alleen wie het incident en zijn aangepaste velden mag zien, kan de bestanden ervan downloaden.
- **Overal elders bij naam, niet als link.** De incidentenlijst en de CSV-export ervan, de feed, notitiesjablonen en berichten aan abonnees tonen een bestandsveld als de namen van zijn bestanden. Het filter van de lijst vraagt of het veld **Heeft bestanden** of **Geen bestanden** heeft. Slack en Microsoft Teams laten bestandsvelden weg uit de aangepaste velden die je er kunt bewerken: voeg bestanden toe in OneUptime.
- **Verwijderd zodra niets ze meer vasthoudt.** Een bestand dat wordt verwijderd of vervangen, en de bestanden van een verwijderd incident, worden verwijderd, tenzij iets anders, zoals een ander incident of een sjabloon, ze nog vasthoudt.
- **Via de API en Terraform.** Upload het bestand met `POST /api/file` in het project van het incident, met zijn `name`, zijn `fileType` en de bytes als base64 in `file`, en zet het veld daarna op de `_id` die terugkomt. Het veld leest terug als de bestanden die het bevat, elk met zijn `fileId`, `name`, `fileType` en `size`. Schrijf in Terraform elk bestand als `{ fileId = oneuptime_file.contract.id }`, zodat het plan overeenkomt met wat het veld teruggeeft.

### Verplicht bij aanmaken wordt alleen door het dashboard gecontroleerd

**Verplicht bij aanmaken** houdt het formulier **Incident melden** tegen, en verder niets. Incidenten die een monitor, de API, Slack, Microsoft Teams of AI opent, kunnen geen formulier invullen, dus ze worden aangemaakt met het veld leeg. Zodra een incident bestaat, blijft elk veld optioneel op de pagina **Aangepaste velden** ervan, zodat een responder die midden in een storing één waarde verbetert, nooit om alle andere wordt gevraagd. Zie het als een geheugensteun voor de mensen die incidenten melden, niet als een belofte dat elk incident een waarde heeft.

De [aangepaste velden bij aanmaken](#aangepaste-velden-bij-aanmaken) van een sjabloon zijn hetzelfde: ze geven vorm aan het formulier **Incident melden** en aan niets anders. [Formulieren](/docs/forms/building#verplichte-vragen) zijn de uitzondering, omdat de server de vragen **Verplicht** van een formulier controleert als het formulier wordt verstuurd.

### Velden die uit een monitor worden gekopieerd

Een aangepast veld kan zijn waarde halen uit een aangepast veld van de monitoren van het incident, in plaats van dat ze wordt getypt — een regio of een klantniveau dat je monitoren al vastleggen bijvoorbeeld. Om er een te maken, open je het menu **Meer** (**⋯**) naast **Aangepast veld voor incidenten aanmaken** en kies je **Gekoppeld aangepast veld aanmaken**. Het vraagt om drie dingen:

- **Monitorveld** — het aangepaste monitorveld dat wordt gekopieerd. Elk veld wordt aangeboden, elk met zijn type onder zijn naam. Het nieuwe veld krijgt dat type, en de opties van een vervolgkeuzelijst, zodat de twee altijd overeenkomen.
- **Veldnaam** — begint als de naam van het monitorveld, tot je een andere typt.
- **Veldbeschrijving** — optioneel.

De waarde wordt ingevuld als een incident met een monitor wordt aangemaakt, en bijgewerkt als de waarde van de monitor verandert. Hebben de monitoren van een incident verschillende waarden, dan blijft een veld met één waarde zoals het is en krijgt een veld met meerdere keuzes ze allemaal. Kopiëren wist nooit een waarde: een incident zonder monitor houdt wat erop is getypt, en de waarde van de monitor wissen laat de kopieën ongemoeid. De stap **Details** vraagt niet om een gekopieerd veld zodra het incident een monitor heeft.

Om de waarde van een bestaand veld uit een monitor te kopiëren, te wijzigen welk monitorveld het kopieert, of weer terug te gaan naar typen, open je **Bewerken** op de rij van het veld en gebruik je **Waarde overnemen van** onder **Meer velden**. Aangepaste velden van waarschuwingen en van gepland onderhoud kunnen op dezelfde manier uit hun monitoren kopiëren.

### Waarden van aangepaste velden via de API

Bij `POST /api/incident` en bij updates van een incident is `customFields` een object met de **Veldnaam** van elk veld als sleutel:

```json title="customFields"
{
  "customFields": {
    "Impact": "Major",
    "Estimated Duration": 90,
    "Acknowledgement": true,
    "Expected Resolution": "2026-10-01T14:30:00.000Z"
  }
}
```

Een update vervangt de waarden van alle aangepaste velden van het incident: elk veld dat hij weglaat, verliest zijn waarde, en een bestand dat alleen dat veld bevatte, wordt ermee verwijderd. Om één veld te wijzigen en de andere te behouden, lees je de `customFields` van het incident, wijzig je daarin jouw veld en stuur je ze allemaal.

Als een gebruiker of een API-sleutel een incident aanmaakt of bijwerkt, moet elke waarde die het verzoek instelt of wijzigt bij haar veld passen, anders wordt het verzoek geweigerd met een fout `400` die het veld en de meegestuurde waarde noemt:

| Veldtype                                                           | Accepteert                                                     |
| ------------------------------------------------------------------ | -------------------------------------------------------------- |
| **Tekst**, **Lange tekst**, **Opgemaakte tekst (Markdown)**        | Tekst. Een getal, `true` of `false` wordt opgeslagen zoals verstuurd. |
| **Nummer**                                                         | Een getal, of tekst die er een is, zoals `"42"`.               |
| **Booleaans**                                                      | `true` of `false`, of de tekst `"true"` of `"false"`.          |
| **Datum**, **Datum en tijd**                                       | Een datum, bij voorkeur als ISO 8601-tekst.                    |
| **Vervolgkeuzelijst (enkele keuze)**                               | Een van zijn opties.                                           |
| **Vervolgkeuzelijst (meerdere keuzes)**                            | Een lijst van zijn opties, of één optie op zichzelf.           |
| **Bestand** | De id van een bestand, of `{ "fileId": "<id>" }`, van een bestand dat in het project van het incident is geüpload. |
| **Meerdere bestanden** | Een lijst daarvan, tot 10, of één op zichzelf. |

Bij een **Vervolgkeuzelijst (meerdere keuzes)** noemt de weigering de eerste 10 items die niet bij de opties horen, en daarna hoeveel er nog meer zijn.

Wat niet wordt gecontroleerd, zodat bestaande integraties blijven werken:

- **Waarden die het verzoek laat zoals ze zijn.** De kaart **Aangepaste velden** stuurt alle waarden terug als je er een opslaat, dus een waarde die werd opgeslagen voordat deze controles bestonden, of een optie van een vervolgkeuzelijst die sindsdien is verwijderd, houdt je nooit tegen om de andere op te slaan. Een veld met meerdere keuzes houdt de items die het al had.
- **Sleutels die niet de naam van een aangepast incidentveld zijn**, zoals de `jiraIssueKey` die de [Jira-integratie](/docs/integrations/jira) schrijft.
- **Lege waarden.** `null` of een lege string wist een veld.
- **Waarden die uit een aangepast monitorveld worden gekopieerd**, en schrijfacties die OneUptime zelf doet.
- **Verplicht bij aanmaken.** De API vraagt nooit om een veld.

Een incident dat een formulier of de stap **Incident aanmaken (één record)** van een workflow vanuit een sjabloon meldt (`createdIncidentTemplateId`), begint met de waarden van de aangepaste velden van het sjabloon, veld voor veld samengevoegd onder de waarden die het meestuurt (zie [Hoe een sjabloon wordt toegepast](#hoe-een-sjabloon-wordt-toegepast)). Een API-sleutel kan niet vanuit een sjabloon melden: een verzoek dat `createdIncidentTemplateId` meestuurt, wordt geweigerd.

### Een veld hernoemen

Waarden worden opgeslagen onder de naam van het veld, dus een veld hernoemen moet ze verplaatsen. Als je een nieuwe **Veldnaam** opslaat, verplaatst OneUptime de waarde van het veld naar de nieuwe naam op elk incident en elk incidentsjabloon in het project, en werkt het de opgeslagen weergaven van de incidentenlijst bij die het veld tonen of erop filteren. Het verplaatsen start geen workflow **Bij bijwerken: Incident**, en verandert het tijdstip van de laatste update van geen enkel incident. De **Sjabloonvariabele** van het veld blijft zoals ze was, dus notitiesjablonen, aangepaste meldingssjablonen voor abonnees en webhook-integraties die haar gebruiken, blijven werken. De aangepaste velden van alle andere middelen worden op dezelfde manier hernoemd, en een veld dat een monitorveld kopieert, blijft het onder de nieuwe naam kopiëren.

Twee hernoemingen worden geweigerd: een naar een naam die een ander aangepast incidentveld al heeft (vergeleken zonder op hoofdletters te letten), en een API-verzoek dat meerdere velden tegelijk zou hernoemen. Workflows en API-clients die een waarde lezen of schrijven bij de oude naam van het veld, moeten worden omgezet naar de nieuwe.

Na een hernoeming bevat het veld alleen zijn eigen waarden. Een veld verwijderen laat zijn waarden achter op de incidenten die ze hadden, dus incidenten kunnen onder de nieuwe naam nog waarden hebben van een veld dat werd verwijderd; de hernoeming wist die, in plaats van ze als antwoorden van dit veld te tonen of naar abonnees te sturen. Elk incident en sjabloon verhuist samen: mislukt het verplaatsen, dan verandert geen ervan, houdt het veld zijn oude naam en meldt het opslaan een fout, zodat je het gewoon opnieuw kunt proberen. Een veld dat wordt **aangemaakt** met de naam van een verwijderd veld, is anders: het toont de waarden die dat veld achterliet, en stuurt ze naar abonnees zodra **Opnemen in meldingen aan abonnees** aanstaat.

Een veld verwijderen laat de vragen ernaar in elk [formulier](/docs/forms/building#aangepaste-velden) van het project staan, maar ze worden niet meer gesteld: de formulierbouwer markeert elke vraag zodat je haar kunt verwijderen. Een veld dat met dezelfde naam opnieuw wordt aangemaakt, is een nieuw veld, en er wordt in een formulier niet naar gevraagd tot iemand het daar toevoegt. Incidentsjablonen houden hun instelling **Aangepaste velden bij aanmaken** ervoor.

### De opties van een vervolgkeuzelijst wijzigen

De opties van een veld **Vervolgkeuzelijst (enkele keuze)** of **Vervolgkeuzelijst (meerdere keuzes)** kunnen op elk moment worden gewijzigd: open **Bewerken** op de rij van het veld. Een incident slaat de tekst op van de optie die het kreeg, dus wat een wijziging doet met de incidenten die een optie hebben, hangt af van de wijziging:

| Wat je met een optie doet                | Wat er gebeurt met de incidenten die haar hebben                                                                   |
| ---------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| Er een **toevoegen**                     | Niets. Ze wordt vanaf nu aangeboden.                                                                               |
| Haar **hernoemen** (de tekst wijzigen)   | Ze tonen de nieuwe naam. Onder de optie zegt het formulier bij hoeveel incidenten dat gebeurt.                     |
| Haar **weghalen** (de prullenbak ernaast) | Ze houden haar, getoond als _geen optie meer_, tenzij je onder **Geen opties meer** een andere optie voor ze kiest. |
| Haar aan de greep **slepen**             | Niets. Alleen de volgorde waarin de opties staan, verandert.                                                       |

Als het formulier opent, telt het hoeveel incidenten elke waarde hebben. **Geen opties meer** noemt elke optie die je weghaalt en die een incident nog heeft, en elke waarde die incidenten hebben en die nooit een optie was (een die via de API is geschreven bijvoorbeeld), elk met hoeveel incidenten haar hebben. Houd elke waarde zoals ze is of kies de optie die die incidenten in plaats daarvan moeten hebben. **Ongedaan maken** zet een optie terug die je per ongeluk weghaalde.

Als je opslaat, worden een hernoemde optie en een waarde waarvoor je een optie kiest verplaatst: op elk incident en incidentsjabloon in het project, in de opgeslagen weergaven van de incidentenlijst die erop filteren, en in de antwoorden die [formuliersjablonen](/docs/forms/building) voor het veld geven. Een vraag van een formulier die alleen bij die optie wordt getoond, wordt er nog steeds bij getoond. Net als bij een hernoemd veld start het verplaatsen geen workflow **Bij bijwerken: Incident** en verandert het het tijdstip van de laatste update van geen enkel incident; mislukt het, dan verplaatst er niets en houdt het veld zijn oude opties. Workflows, API-clients en Terraform-configuraties die een optie bij de oude tekst schrijven, hebben de nieuwe tekst nodig.

Een incident waarvan de waarde niet meer door zijn veld wordt aangeboden, toont de waarde, gemarkeerd als _geen optie meer_, op zijn pagina **Aangepaste velden** en in de incidentenlijst. Zijn andere velden bewerken houdt haar; kies een andere optie om haar te wijzigen.

De aangepaste velden van alle andere middelen werken op dezelfde manier: monitoren, waarschuwingen, onderhoudsgebeurtenissen, statuspagina's, bereikbaarheidsbeleid, teams, teamleden en inventarisitems. Een optie van een monitorveld hernoemen, of er een toevoegen, doet hetzelfde bij de incident-, waarschuwings- en gepland-onderhoudsvelden die het kopiëren (zie [Velden die uit een monitor worden gekopieerd](#velden-die-uit-een-monitor-worden-gekopieerd)), zodat die elke waarde blijven aanbieden die ze kopiëren.

Stuur via de API de nieuwe lijst als `dropdownOptions`, en de hernoemingen in `miscDataProps`:

```json
{
  "data": { "dropdownOptions": "Facility Alpha\nFacility B" },
  "miscDataProps": {
    "renamedDropdownOptions": [{ "from": "Facility A", "to": "Facility Alpha" }]
  }
}
```

Elke `to` moet na het opslaan een van de opties van het veld zijn, en elke `from` kan maar één keer worden hernoemd. Zonder `renamedDropdownOptions` verandert de lijst en blijft elke opgeslagen waarde zoals ze is, wat ook gebeurt als je `dropdown_options` in Terraform wijzigt.

### Terraform

De instellingen staan op de resource `oneuptime_incident_custom_field` als `sort_order`, `show_on_create`, `is_required_on_create` en `include_in_subscriber_notifications`. `variable_key` is alleen-lezen: de sleutel die OneUptime vormde toen het veld werd aangemaakt.

Laat `sort_order` weg en een nieuw veld komt aan het eind van de lijst. Een getal dat je opgeeft, blijft zoals je het schreef, en daarvoor schuift geen ander veld op, ook niet als een ander veld het al heeft: van de twee wordt het oudste eerst getoond.

## Metingen

Een meting is de tijd tussen twee momenten in een incident. De **tijd tot bevestiging** is de tijd vanaf het moment dat een incident wordt gemeld tot iemand het bevestigt; de **tijd tot oplossing** loopt van het melden tot het oplossen. Je stelt een meting één keer in, en OneUptime berekent haar voor elk incident, ook voor eerdere incidenten, en zet haar in een grafiek, zodat je kunt zien of je team sneller wordt.

Ga naar **Incidenten → Instellingen → Velden en workflow → Metingen** (`/dashboard/{projectId}/incidents/settings/measurements`) en kies **Incident Measurement aanmaken**. Elke definitie heeft een **naam**, een **beginpunt** en een **eindpunt**. De blijvende **sleutel** wordt gevormd uit de naam terwijl je die typt — "Time to Detect" krijgt `time-to-detect` — dus er is niets in te vullen. Om zelf een sleutel te kiezen, kies je **Bewerken** ernaast voordat je de meting aanmaakt.

```mermaid title="Een meting is de tijd tussen twee momenten"
flowchart TB
    declared["Het incident wordt gemeld"] -->|"Tijd tot bevestiging"| acknowledged["Het incident wordt bevestigd"]
    declared -->|"Tijd tot oplossing"| resolved["Het incident wordt opgelost"]
    resolved -->|"Tijd tot postmortem"| postmortem["Het postmortem wordt gepubliceerd"]
```

Waarschuwingen en onderhoudsgebeurtenissen hebben dezelfde functie, onder **Waarschuwingen → Instellingen → Sjablonen en velden → Metingen** en **Gepland onderhoud → Instellingen → Metingen**. Alles hieronder geldt voor alle drie, elk met zijn eigen momenten.

### Kant-en-klare metingen

Het formulier opent op **Wat wilt u meten?**. Kies een van deze en de naam, de beschrijving en beide momenten ervan worden ingevuld: **Volgende** toont de momenten, en de meting wordt vanaf die laatste stap aangemaakt.

| Waar              | Meting                                | Begint wanneer                               | Eindigt wanneer                   |
| ----------------- | ------------------------------------- | -------------------------------------------- | --------------------------------- |
| Incidenten        | **Tijd tot bevestiging**              | Het incident wordt gemeld                    | Het incident wordt bevestigd      |
| Incidenten        | **Tijd tot bevestiging na de oproep** | Iemand wordt voor het eerst opgeroepen                    | Het incident wordt bevestigd      |
| Incidenten        | **Tijd tot oplossing**                | Het incident wordt gemeld                    | Het incident wordt opgelost       |
| Incidenten        | **Tijd tot postmortem**               | Het incident wordt opgelost                  | Het postmortem wordt gepubliceerd |
| Waarschuwingen    | **Tijd tot bevestiging**              | De waarschuwing wordt aangemaakt             | De waarschuwing wordt bevestigd   |
| Waarschuwingen    | **Tijd tot bevestiging na de oproep** | Iemand wordt voor het eerst opgeroepen                    | De waarschuwing wordt bevestigd   |
| Waarschuwingen    | **Tijd tot oplossing**                | De waarschuwing wordt aangemaakt             | De waarschuwing wordt opgelost    |
| Gepland onderhoud | **Vertraagde start**                  | Het onderhoud moet volgens planning beginnen | Het onderhoud begint              |
| Gepland onderhoud | **Uitloop**                           | Het onderhoud moet volgens planning eindigen | Het onderhoud eindigt             |
| Gepland onderhoud | **Duur van het onderhoud**            | Het onderhoud begint                         | Het onderhoud eindigt             |

Kies **Iets anders** om de twee momenten zelf te kiezen. Een naam die je hebt getypt, blijft behouden als je een van deze kiest.

### De twee momenten kiezen

De tweede stap, **Begin en einde**, heeft **Begint wanneer** en **Eindigt wanneer**. Elk toont in gewone woorden de momenten waarop een meting kan beginnen of eindigen. Een nieuwe meting begint als het incident wordt gemeld, dus meestal kies je alleen waar ze eindigt.

| Moment                                            | Wanneer het gebeurt                                                          | In de API opgeslagen als                              |
| ------------------------------------------------- | ---------------------------------------------------------------------------- | ----------------------------------------------------- |
| **Het incident wordt gemeld**                     | Wanneer het incident in OneUptime begon: wanneer het werd aangemaakt, tenzij iemand een eerder tijdstip instelde. | `Declared At` (`Timeline Start` is hetzelfde moment) |
| **Iemand wordt voor het eerst opgeroepen**                     | Wanneer een bereikbaarheidsbeleid of een directe oproep voor het eerst iemand over het incident op de hoogte brengt — zie hieronder. | `First Paged At`                                      |
| **Het incident wordt bevestigd**                  | Wanneer het je bevestigde status bereikt, of een status daarna (rechtstreeks oplossen vanaf het begin telt ook). | `State Role Entered`, rol `Acknowledged`   |
| **Het incident wordt opgelost**                   | Wanneer het je opgeloste status bereikt.                                     | `State Role Entered`, rol `Resolved`                  |
| **Het postmortem wordt gepubliceerd**             | Wanneer het postmortem van het incident wordt gepubliceerd.                  | `Postmortem Posted At`                                |
| **Het incident komt in een status die u kiest**   | Een van je incidentstatussen. Het formulier vraagt dan welke.                | `State Entered`, met de status                        |
| **De impact begint**                              | Wanneer klanten voor het eerst werden getroffen — zie hieronder.             | `Impact Started At`                                   |
| **Het incident komt in zijn eerste status**       | Wanneer het de status bereikt waarin nieuwe incidenten beginnen, zoals Identified. | `State Role Entered`, rol `Created`             |
| **Het incident wordt in OneUptime aangemaakt**    | Meestal hetzelfde moment als het melden.                                     | `Created At`                                          |

Waarschuwingen beginnen vanaf **De waarschuwing wordt aangemaakt** en hebben geen postmortem; gepland onderhoud voegt **Het onderhoud moet volgens planning beginnen** en **Het onderhoud moet volgens planning eindigen** toe, het geplande venster, naast **Het onderhoud begint**, **Het onderhoud eindigt** en **Het onderhoud wordt afgerond**.

Het bereiken van **bevestigd** of **opgelost** volgt de status die die rol vervult, dus het blijft werken als je de status hernoemt of vervangt. **Een status die je kiest** zit vast aan die ene status.

### Meer velden

Een paar opties die de meeste metingen nooit wijzigen, zijn ingeklapt onder **Meer velden** aan het eind van de stap **Begin en einde**, ingesteld op de standaarden die de API ook gebruikt. Ingeklapt noemt de kop ze en toont hij de opties die zijn gewijzigd.

- **Als het begin vaker dan eens voorkomt** en **Als het einde vaker dan eens voorkomt** verschijnen bij een moment dat een status bereikt. Een heropend incident kan dezelfde status opnieuw bereiken. **De eerste keer gebruiken** is de standaard en komt overeen met de ingebouwde tijden van incidenten; **De laatste keer gebruiken** volgt een heropend incident tot zijn laatste doorgang.
- **Duur weergeven in** is de eenheid die de grafieken van de meting gebruiken. **Automatisch** is de standaard: het legt seconden vast, die grafieken tonen als seconden, minuten, uren of dagen naarmate de getallen groeien. **Minuten**, **Uren** of **Dagen** houden een grafiek in één eenheid. Elk punt wordt geschreven in de eenheid die je kiest, en die wijzigen schrijft de punten van de meting opnieuw in de nieuwe eenheid.
- **Samenvatting van de grafiek** is hoe **Grafiek bekijken** veel incidenten samenvat: standaard **Gemiddelde**, of **Mediaan**, het 90e, 95e of 99e percentiel, **Langste** of **Kortste**.
- **Tonen op incidentpagina's** zet de meting op de kaart **Metingen** op de pagina van elk incident (zie hieronder). Het staat standaard aan; zet het uit voor een meting die je alleen in een grafiek wilt. Waarschuwingen en gepland onderhoud noemen het **Tonen op waarschuwingspagina's** en **Tonen op pagina's van onderhoudsgebeurtenissen**.

Een meting bewerken voegt een schakelaar **Ingeschakeld** toe: zet die uit om te stoppen met het meten van incidenten. De getallen ervan verdwijnen uit de grafieken en van de pagina's van de incidenten, ook van eerdere, totdat je die weer aanzet.

### Wat een meting rapporteert

| Status             | Betekenis                                                                                 |
| ------------------ | ----------------------------------------------------------------------------------------- |
| **Recorded**       | Beide momenten zijn gebeurd. De duur staat op het incident en in de grafiek.              |
| **In behandeling** | Een moment is nog niet gebeurd, maar kan nog gebeuren — het incident is nog open.         |
| **Not Applicable** | Een moment kan nooit gebeuren — de status werd overgeslagen, of het tijdstip werd nooit vastgelegd. |
| **Invalid**        | Beide momenten zijn gebeurd, maar het einde ligt vóór het begin. Je vastgelegde tijden spreken elkaar tegen. |

Alleen waarden **Recorded** worden punten in de grafiek. Een overgeslagen moment schrijft niets in plaats van een nul, dus het kan een gemiddelde niet zijn kant op trekken.

**Invalid** is de status om in de gaten te houden. Het is wat een meting zegt als de tijdlijn waaruit ze werd berekend, niet klopt — bijvoorbeeld een einde 17 minuten vóór het begin. Dat valt bewust meer op dan een aannemelijk ogend getal waar niemand vragen bij stelt.

### Op de pagina van elk incident

De pagina van elk incident toont de eigen metingen op een kaart **Metingen**, direct onder **Incidentdetails**, in de volgorde van de lijst op deze instellingenpagina. Elke meting zegt wat ze meet — **Gemeld → Bevestigd** — en wat ze voor dit incident aangeeft:

| Ze toont                              | Wanneer                                                                                                                          |
| ------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------- |
| Een duur, zoals **4 minuten**         | Beide momenten zijn gebeurd (**Recorded**). Ze staat in de eenheid van de meting: **Automatisch** leest als de andere tijden op de pagina, **1 uur en 5 minuten**, en **Uren** leest **1,5 uur**. |
| **Loopt al 12 minuten**               | De klok is gestart en het einde is nog niet gebeurd. Ze telt op zolang de pagina openstaat.                                      |
| **Nog niet begonnen**                 | Het begin is nog niet gebeurd, of is een tijdstip dat nog moet komen, zoals de geplande start van een onderhoudsgebeurtenis.       |
| **Niet bereikt**                      | Het incident is opgelost, en het moment waarop de meting wachtte, kwam nooit — een incident dat werd opgelost zonder te zijn bevestigd, of zonder dat er iemand werd opgeroepen. |
| **Niet gemeten**                      | Een moment kan nooit gebeuren (**Not Applicable**), met de reden, zoals een overgeslagen status.                                 |
| **Eindigt vóór het begint**           | De vastgelegde tijden spreken elkaar tegen (**Invalid**), met hoe ver ze uit elkaar liggen.                                      |
| **Nog niet berekend**                 | OneUptime heeft haar voor dit incident nog niet berekend, zoals direct nadat de meting werd aangemaakt.                          |

Een meting waarvan je het begin of het einde wijzigt, blijft op elk incident haar oude waarde tonen tot OneUptime haar opnieuw heeft berekend, net als haar grafiek. Direct na een statuswijziging vanuit de kop van het incident toont de kaart de nieuwe waarden zodra OneUptime ze heeft berekend, meestal meteen.

Waarschuwingen en onderhoudsgebeurtenissen hebben dezelfde kaart op hun pagina's. Bij een onderhoudsgebeurtenis verschijnt **Niet bereikt** zodra de gebeurtenis is afgelopen: zodra die in de beëindigde of de voltooide status staat, of in een eigen status na de beëindigde status. Haar momenten volgen dezelfde plaatsen: **Het onderhoud begint**, **Het onderhoud eindigt** en **Het onderhoud wordt afgerond** zijn de stappen naar een status waarin de gebeurtenis loopt, voorbij of voltooid is, vanuit een status waarin ze dat niet was — een gebeurtenis die rechtstreeks vanuit de lopende status wordt voltooid, eindigt dus daar, een gebeurtenis die vanuit de beëindigde status rechtstreeks naar een eigen status na de voltooide status gaat, wordt daar voltooid, en vanuit de voltooide status doorgaan naar zo'n status voltooit niets opnieuw. Zie [Onderhoudsgebeurtenissen](/docs/status-pages/subscribers#onderhoudsgebeurtenissen). De kaart wordt weggelaten als geen enkele ingeschakelde meting **Tonen op incidentpagina's** aan heeft staan, en voor iemand die geen metingen mag lezen.

### Begin van de impact, en waarom het leeg is

**Begin van de impact** is een veld op het incident, en op de waarschuwing. Het is standaard leeg en OneUptime vult het nooit in. Het wordt vastgelegd door een incidentformulier dat vraagt wanneer de impact begon (zie [Formulieren](/docs/forms/index)), of via de API. Zolang het niet is vastgelegd, heeft een meting die begint of eindigt bij **De impact begint** geen getal voor dat incident.

Dat is precies de bedoeling. `Declared At` legt vast wanneer OneUptime het te weten kwam, wat voor een incident dat door een monitor wordt geactiveerd het moment is waarop de criteria werden verwerkt — niet wanneer de impact begon. Als "Time to Detect" standaard als begin hetzelfde tijdstip zou nemen dat het einde gebruikt, zou elk incident nul rapporteren en zou de grafiek zeggen "we detecteren meteen". Een leeg veld en een meting **Not Applicable** zeggen wat waar is: niemand heeft vastgelegd wanneer dit begon.

### Tijd tot bevestiging na de oproep

**Tijd tot bevestiging** telt vanaf het moment dat het incident wordt gemeld, dus een incident waarvoor tot de ochtend niemand wordt opgeroepen, toont uren wachttijd die geen enkele dienstdoende heeft gezien. **Tijd tot bevestiging na de oproep** telt in plaats daarvan vanaf **Iemand wordt voor het eerst opgeroepen**: de eerste keer dat een bereikbaarheidsbeleid of een directe oproep iemand over het incident op de hoogte bracht. Ze eindigt wanneer het incident wordt bevestigd, volgens dezelfde regel als de tijd tot bevestiging.

OneUptime legt dat moment vast op het incident, en op de waarschuwing, als `First Paged At`, één keer, en verplaatst het nooit. Alleen een oproep die echt is uitgegaan, telt: op de **Tijdlijn van de uitvoering** van een bereikbaarheidsbeleid of een directe oproep, een persoon van wie de oproep werd verzonden, bevestigd of geëscaleerd. Een stap die **Overgeslagen** werd of op **Fout** eindigde, telt niet, en evenmin een beleid dat startte maar niemand opriep, zoals een beleid met een rooster waarin niemand dienst had. Incidenten waarvoor al werd opgeroepen voordat `First Paged At` bestond, krijgen dat moment uit hun bereikbaarheidsuitvoeringen.

Een incident waarvoor niemand werd opgeroepen, heeft geen waarde: **Nog niet begonnen** zolang het open is, en **Niet bereikt** zodra het is opgelost. De grafiek kan per ernst worden opgesplitst, zodat je ziet hoe snel er per ernst wordt gereageerd zodra iemand is opgeroepen. De pagina van het incident zegt het ook: onder de status die het bevestigde vermeldt de kop hoe lang na de eerste oproep dat was, zoals **4 minuten na de oproep**. De metriek voor de tijd tot bevestiging en de MTTA in de samenvattingen in Slack en Microsoft Teams tellen nog steeds vanaf het moment dat het incident werd gemeld.

### Een verkeerd tijdstempel corrigeren

Elke meting wordt vanaf nul opnieuw berekend telkens als de gegevens eronder veranderen — een item van de statustijdlijn dat wordt aangemaakt, bewerkt of verwijderd, `Impact Started At`, `Declared At` of `Postmortem Posted At` die op het incident worden gecorrigeerd, of de eerste oproep ervan die uitgaat. Er wordt niets stapsgewijs bijgewerkt, dus er is geen verouderde waarde om te herstellen.

Het veld **Begint op** van een item van de statustijdlijn is bewerkbaar. Werd een incident om 09:12 bevestigd maar zegt het item 09:29, corrigeer dan het item, en elke meting die ervan is afgeleid, schuift mee. Het item ervoor eindigt dan op de nieuwe tijd, die tussen het begin van het item ervoor en dat van het item erna moet liggen.

### Grafieken, API en Terraform

Kies **Grafiek bekijken** bij een meting om haar grafiek in de metriekverkenner te openen, over de afgelopen maand, samengevat op haar manier. Elke ingeschakelde meting schrijft een metriek met de naam `oneuptime.incident.measurement.<key>`, die je ook aan elk dashboard kunt toevoegen. Waarschuwingen gebruiken `oneuptime.alert.measurement.<key>` en gepland onderhoud gebruikt `oneuptime.scheduled-maintenance.measurement.<key>`. De kolom **Sleutel** van de lijst, standaard verborgen, toont de sleutel van elke meting.

Definities zijn gewone API-resources, dus de Terraform-provider beheert ze als `oneuptime_incident_measurement`, `oneuptime_alert_measurement` en `oneuptime_scheduled_maintenance_measurement`. Berekende waarden zijn alleen-lezen en verschijnen als gegevensbronnen. Weggelaten nemen de opties onder **Meer velden** dezelfde standaarden aan als in het dashboard: `unit` is `seconds` (of `minutes`, `hours`, `days`), `aggregation_type` is `Avg` (of `P50`, `P90`, `P95`, `P99`, `Max`, `Min`), en `start_state_occurrence` en `end_state_occurrence` zijn `First` (of `Last`). `show_on_incident_view` (`show_on_alert_view`, `show_on_scheduled_maintenance_view`) is `true`.

De **sleutel** is blijvend omdat hij deel uitmaakt van de naam van de metriek — hem wijzigen zou de reeks verweesd achterlaten. Hernoem de meting zo vaak je wilt; de sleutel blijft.

Via de API en in Terraform kan de sleutel ook worden weggelaten: hij wordt gevormd uit de naam, met `-2`, `-3` enzovoort erachter als een andere meting van het project hem al heeft. Een sleutel die je wel meestuurt, blijft zoals je hem schreef. Hij moet bestaan uit kleine letters, cijfers en koppeltekens, beginnen met een letter of een cijfer, maximaal 50 tekens lang zijn, en geen andere meting van het project mag hem hebben.

### Overstappen vanaf een ander incidentplatform

Kom je van een tool met declaratieve definities van metingen, dan zijn ze direct over te zetten:

| Hun meting              | Stel het hier in als                                                                                |
| ----------------------- | --------------------------------------------------------------------------------------------------- |
| Time to Detect          | **Iets anders**: **De impact begint** → **Het incident wordt gemeld**                               |
| Time to Acknowledge     | De kant-en-klare **Tijd tot bevestiging**                                                           |
| Time to Mitigate        | **Iets anders**: **Het incident wordt gemeld** → **Het incident komt in een status die u kiest**, een status **Mitigated** die je tussen Bevestigd en Opgelost toevoegt |
| Time to Resolve         | De kant-en-klare **Tijd tot oplossing**                                                             |

Time to Mitigate heeft een status nodig die standaard niet bestaat. Voeg die toe onder **Incidenten → Instellingen → Statussen en ernst → Status incident** — een nieuwe status wordt net boven de opgeloste status toegevoegd, en je kunt hem overal tussen de andere slepen.

> [!NOTE]
> **Eén ding om te weten over de geschiedenis.** Een meting die je vandaag aanmaakt, wordt op de achtergrond ook voor eerdere incidenten berekend: de waarde op elk incident en het punt ervan in de grafiek. Wijzigen waar een meting begint of eindigt, of haar eenheid, berekent haar opnieuw voor elk incident. Wil je de oude getallen houden, maak dan in plaats daarvan een nieuwe meting aan.

## Incidentrollen

Incidentrollen zijn de benoemde taken waaraan je mensen toewijst tijdens een respons. Definieer ze onder **Incidenten → Instellingen → Velden en workflow → Incidentrollen** (`/dashboard/{projectId}/incidents/settings/roles`). De tabel toont de naam en de beschrijving van elke rol.

Een nieuw project begint met één rol, **Incidentcommandant**, de persoon die de leiding heeft over de respons. OneUptime vult die voor je in: meld je vanuit het dashboard een incident zonder iemand voor de rol te kiezen, dan word jij de Incident Commander ervan, en een incident dat er nog geen heeft, krijgt de eerste persoon die de status ervan wijzigt, tenzij die al een andere rol erop heeft. Incident Commander kan worden hernoemd, maar niet verwijderd, en wordt altijd door één persoon vervuld. Het **Verwijderen** ervan is vergrendeld, en zegt waarom.

Voeg de andere rollen toe die je team gebruikt, zoals Responder, Communications Lead of Scribe, met **Incidentrol aanmaken**. Het formulier is één pagina: een naam en een beschrijving, en dan **Meer velden**, ingeklapt, met **Meerdere gebruikers toestaan**, het pictogram van de rol en haar kleur. De kleur van een nieuwe rol is al gekozen, een kleur die de rollen in de lijst nog niet gebruiken, en het pictogram is optioneel, dus je opent **Meer velden** alleen om ze te wijzigen. Een rol wordt per incident door één persoon vervuld, tenzij je **Meerdere gebruikers toestaan** aanzet. Zolang iemand haar heeft, wordt een tweede persoon geweigerd, ook via de API en in een workflow, met de naam van wie haar heeft: draag haar in plaats daarvan over met **Opnieuw toewijzen**. Projecten die door eerdere versies van OneUptime zijn aangemaakt, begonnen ook met Responder, Communications Lead en Observer. Die houden ze tot je ze verwijdert. In OneUptime Cloud vraagt het toevoegen of wijzigen van een rol het abonnement **Growth** of hoger.

Rollen zijn alleen definities. Je wijst er per incident mensen aan toe — de meldwizard vraagt erom in de stap **Bereikbaarheid en rollen**, met een veld **Incidentrollen toewijzen**, en elk incident heeft een pagina **Rollen** in het zijmenu. De criteria van een monitor en een groeperingsregel voor incidenten kunnen er van tevoren mensen voor kiezen. Elk van deze formulieren vraagt erom met dezelfde kaarten, één per rol: een rol met het label **Primair** is Incident Commander of een andere primaire rol, en een rol voor één persoon laat zijn kiezer weg zodra hij er een heeft. Op de kaart **Rollen** van een incident biedt een rol voor meerdere personen **Add More** aan. **Opnieuw toewijzen** draagt een rol in één stap over van de persoon die hem heeft aan iemand anders, en vereist toestemming om de rollen van het incident te wijzigen (**Edit Incident Member** in een aangepaste rol); **Verwijderen** haalt iemand van een rol af, en vereist **Delete Incident Member**. Op een incident dat uw toestemming niet bereikt, omdat die beperkt is tot sommige labels of tot de incidenten waarvan u eigenaar bent, zijn ze vergrendeld en zeggen ze waarom.

### Een rol archiveren

Archiveer een rol die uw team niet meer gebruikt via het menu **⋯** van de rij, in plaats van die te verwijderen. Wie de rol bij een incident heeft, behoudt hem, maar niemand kan hem nog krijgen: de rolkiezers laten hem weg, of tonen hem alleen met de mensen die hem hebben, en de API weigert hem. De primaire rol, en elke rol die niet kan worden verwijderd, kunnen niet worden gearchiveerd. Gearchiveerde rollen staan apart, in de ingeklapte sectie **Gearchiveerde incidentrollen**, waar **Uit het archief halen** er een terugzet.

## Nummervoorvoegsels

Elk incident krijgt een nummer uit een teller per project. Zonder voorvoegsel verschijnt het als `#42`; met een voorvoegsel als `INC-42`. Zegt je team hardop "INC-42", laat het product het dan ook zeggen. Nieuwe projecten beginnen met `INC-` voor incidenten en `IE-` voor incidentepisodes.

Ga naar **Incidenten → Instellingen → Nummering** (`/dashboard/{projectId}/incidents/settings/numbering`). De kaart **Nummervoorvoegsel** heeft een rij voor **Incidenten** en een voor **Incidentepisodes**. Elke rij toont het voorvoegsel en een voorbeeld van het nummer dat het vormt: `INC-`, en dan **Voorbeeld:** `INC-42`. Een project zonder voorvoegsel toont **Geen voorvoegsel** en `#42`.

:::steps
1. Klik op **Bijwerken**. Het dialoogvenster **Nummervoorvoegsel bewerken** opent, met twee velden: **Voorvoegsel incidentnummer** (voorbeeldtekst `INC-`) en **Nummervoorvoegsel voor incident-episode** (voorbeeldtekst `IE-`).
2. Typ het voorvoegsel. Onder elk veld toont **Voorvertoning:** het nummer terwijl je typt, zodat je `OPS-42` ziet voordat je `OPS-` opslaat. Laat een veld leeg om terug te gaan naar `#`.
3. Klik op **Wijzigingen opslaan**. Incidenten en episodes die vanaf nu worden aangemaakt, krijgen het nieuwe voorvoegsel.
:::

Een voorvoegsel:

- heeft maximaal 20 tekens;
- gebruikt letters (van elk alfabet), cijfers en `-` `_` `.` `/` `:` `#` — geen spaties, en niets wat Markdown, Slack of HTML als opmaak zou lezen;
- eindigt niet op een cijfer, dat met het nummer zou samenvloeien: `SEV1` zou van incident 42 `SEV142` maken.

Het dialoogvenster zegt wat er mis is voordat je opslaat, en de API weigert dezelfde voorvoegsels. Spaties rond een voorvoegsel worden weggehaald.

**Wat een nieuw voorvoegsel verandert.** Alleen incidenten en episodes die worden aangemaakt nadat je hebt opgeslagen, krijgen het nieuwe voorvoegsel. Elk bestaand incident houdt het nummer dat het kreeg: de waarde met voorvoegsel wordt op het incident opgeslagen als `incidentNumberWithPrefix`, en die gebruiken de incidentenlijst, de kop van het incident, meldingen en de namen van de Slack- en Microsoft Teams-kanalen van het incident. De teller loopt door: was het laatste incident `INC-41` en schakel je over naar `OPS-`, dan is het volgende `OPS-42`.

Projecteigenaars, Projectbeheerders en iedereen met **Edit Project** kunnen de voorvoegsels wijzigen. Alle anderen zien ze met de knop **Bijwerken** vergrendeld.

Waarschuwingen en onderhoudsgebeurtenissen hebben dezelfde pagina: **Waarschuwingen → Instellingen → Nummering** voor de nummers van waarschuwingen en waarschuwingsepisodes (`ALT-` en `AE-` in nieuwe projecten), en **Gepland onderhoud → Instellingen → Nummering** voor de nummers van evenementen (`SM-`). Bij alle drie werken de oude adressen van de pagina nog en openen ze **Nummering**: **Meer instellingen** (`…/settings/more`) en **Nummervoorvoegsel** (`…/settings/number-prefix`).

## Volgende nummers

Elk nieuw incident krijgt het nummer na het hoogste dat tot nu toe is gebruikt, en elke nieuwe episode ook: `INC-1`, `INC-2`, `INC-3` vanaf het eerste van een project. Overgestapt van een andere tool? Laat de nummers van OneUptime beginnen na het laatste van die tool, zodat een nummer nooit voor twee verschillende incidenten staat: een team waarvan het laatste incident in de oude tool `INC-2345` was, zet het volgende nummer op `2346`, of op `10000` om de incidenten in OneUptime in één oogopslag te onderscheiden.

De kaart **Volgend nummer**, onder **Nummervoorvoegsel** op dezelfde pagina, heeft een rij voor **Incidenten** en een voor **Incidentepisodes**. Elke rij toont het nummer dat het volgende krijgt, met het voorvoegsel, en dan **Hoogste tot nu toe:** en het hoogste gebruikte nummer, of **Nog geen gebruikt**.

:::steps
1. Klik op **Bijwerken** op de kaart **Volgend nummer**. Het dialoogvenster **Volgend nummer bewerken** opent met **Volgend incidentnummer** en **Volgend incidentepisodenummer**, elk ingevuld met het nummer dat hierna komt en met waar het boven moet liggen.
2. Typ het nummer dat het volgende moet krijgen. Onder elk veld toont **Voorvertoning:** het met het voorvoegsel, zodat je `INC-10000` ziet voordat je `10000` opslaat.
3. Klik op **Wijzigingen opslaan**. Het volgende incident krijgt dat nummer, en de incidenten daarna tellen vanaf daar verder: `INC-10000`, `INC-10001`.
:::

Een volgend nummer:

- is een heel getal van 1 tot 1.000.000.000;
- moet hoger zijn dan het hoogste nummer dat tot nu toe is gebruikt — verwijderde incidenten tellen mee —, zodat een nummer nooit twee keer wordt gebruikt;
- kan weer omlaag zolang geen incident het heeft gebruikt: een typfout zoals `100000` voor `10000` maak je ongedaan door `10000` op te slaan.

Het dialoogvenster zegt wat er mis is voordat je opslaat, en alleen de nummers die je hebt gewijzigd worden opgeslagen. De server controleert dezelfde regels, en als een incident het nummer heeft genomen terwijl het dialoogvenster openstond, zegt hij dat en toont het dialoogvenster het nieuwe hoogste nummer.

**Wat een nieuw volgend nummer verandert.** Bestaande incidenten en episodes houden hun nummer. De server deelt elk nummer in één stap uit terwijl het record wordt aangemaakt, zodat incidenten die op hetzelfde moment worden gemeld — door een monitor, een workflow en een persoon — elk een eigen nummer krijgen, ook terwijl iemand het volgende nummer wijzigt. In de API en in Terraform is het volgende nummer het punt waar de nummers beginnen: `incidentNumbersStartAt` en `incidentEpisodeNumbersStartAt` van het project (`incident_numbers_start_at` en `incident_episode_numbers_start_at` in Terraform). Een waarde gelijk aan of lager dan het hoogste gebruikte nummer wordt geweigerd, en de al ingestelde waarde, opnieuw verzonden, wordt geaccepteerd, zodat een Terraform-apply nog slaagt nadat incidenten haar zijn gepasseerd.

Projecteigenaars, Projectbeheerders en iedereen met **Edit Project** kunnen de volgende nummers wijzigen, net als de voorvoegsels. Alle anderen zien ze met de knop **Bijwerken** vergrendeld.

Waarschuwingen en onderhoudsgebeurtenissen hebben dezelfde kaart op hun pagina's **Nummering**: **Volgend waarschuwingsnummer** en **Volgend waarschuwingsepisodenummer**, en **Volgend nummer van gepland onderhoud**. [Importeren uit een andere tool](/docs/moving-to-oneuptime/incident-io) neemt je inrichting over, niet je eerdere incidenten, en laat de nummers dus zoals ze zijn: stel de volgende nummers in voordat in OneUptime het eerste incident wordt gemeld.

## Schakelaars voor gekoppelde waarschuwingen

Waarschuwingen aan een incident koppelen verandert op zichzelf nooit hun status. Drie projectschakelaars, op de kaart **Gekoppelde waarschuwingen** van **Incidenten → Instellingen → Velden en workflow → Gekoppelde waarschuwingen** (`/dashboard/{projectId}/incidents/settings/linked-alerts`), houden het incident en zijn gekoppelde waarschuwingen gelijk: de eerste twee laten het incident zijn gekoppelde waarschuwingen meenemen, en de derde laat de waarschuwingen het incident oplossen:

- **Gekoppelde waarschuwingen bevestigen wanneer het incident wordt bevestigd** — het incident bevestigen bevestigt elke gekoppelde waarschuwing die nog niet bevestigd is, wat de escalaties van de bereikbaarheidsdienst voor die waarschuwingen stopt.
- **Gekoppelde waarschuwingen oplossen wanneer het incident wordt opgelost** — het incident oplossen lost elke gekoppelde waarschuwing op die nog niet opgelost is, behalve een waarschuwing die nog gekoppeld is aan een ander incident dat niet is opgelost.
- **Incident oplossen wanneer alle gekoppelde waarschuwingen zijn opgelost** — de laatste nog niet opgeloste waarschuwing oplossen die aan een open incident gekoppeld is, lost ook het incident op. Een waarschuwing die aan meerdere incidenten gekoppeld is, lost elk ervan op waarvan de andere gekoppelde waarschuwingen al opgelost zijn.

De eerste twee staan aan in nieuwe projecten; een project dat werd aangemaakt voordat ze standaard aanstonden, houdt de instelling die het had. De derde staat uit tot je hem aanzet, omdat een incident oplossen zijn statuspagina's kan bijwerken en hun abonnees kan informeren. Elk is een schakelaar die wordt opgeslagen zodra je hem omzet. Alleen Projecteigenaars en Projectbeheerders kunnen ze wijzigen; voor alle anderen zijn de schakelaars vergrendeld en zeggen ze welke machtiging ze nodig hebben. Statussen worden vergeleken op hun volgorde, dus eigen statussen tellen mee; waarschuwingen gaan nooit terug, een incident heropenen heropent zijn waarschuwingen niet, en een waarschuwing die wordt gekoppeld aan een incident dat al bevestigd of opgelost is, wordt bij het koppelen gelijkgetrokken. Een van de eerste twee aanzetten draagt de statussen van de gekoppelde waarschuwingen over aan het incident: wie de status van een incident kan wijzigen, of een waarschuwing kan koppelen aan een incident dat al bevestigd of opgelost is, verplaatst ook de waarschuwingen, zonder machtiging om waarschuwingen te bewerken. De derde aanzetten draagt het oplossen van het incident over aan zijn waarschuwingen: wie de laatste ervan oplost, lost het incident op, zonder machtiging om het te wijzigen. [Gekoppelde waarschuwingen](/docs/incidents/linked-alerts) heeft de volledige regels, ook waarom het oplossen van een waarschuwing waarvan de monitor nog faalt, de monitor een nieuwe laat openen.

## Lidmaatschap van episodes

Een incident kan tegelijk in meerdere episodes zitten. **Incidenten → Instellingen → Velden en workflow → Lidmaatschap van episodes** (`/dashboard/{projectId}/incidents/settings/episode-membership`) heeft één schakelaar, **Een incident kan maar in één episode zitten**: zolang hij aanstaat, wordt een incident dat in een episode zit aan geen andere toegevoegd, niet vanuit het dashboard en niet via de API, een workflow of een groeperingsregel, totdat het uit die episode is gehaald. Hij staat uit tot je hem aanzet, en wordt opgeslagen zodra je hem omzet. Alleen Projecteigenaars en Projectbeheerders kunnen hem wijzigen; voor alle anderen is de schakelaar vergrendeld en zegt hij welke machtiging hij nodig heeft. Aanzetten haalt geen enkel incident uit een episode. [Eén episode per incident](/docs/incidents/episodes#eén-episode-per-incident) beschrijft wat elke manier van toevoegen doet zolang hij aanstaat.

## Bereikbaarheidsbeleid

Een bereikbaarheidsbeleid kiezen bij het melden van een incident is standaard optioneel. **Incidenten → Instellingen → Velden en workflow → Bereikbaarheidsbeleid** (`/dashboard/{projectId}/incidents/settings/on-call-policy`) heeft één schakelaar, **Bereikbaarheidsbeleid vereisen bij het melden van een incident**: wanneer deze aan staat, moet iedereen die handmatig een open incident meldt — in het dashboard, Slack of Microsoft Teams — minstens één bereikbaarheidsbeleid kiezen of een incident-sjabloon gebruiken dat er al een instelt. De schakelaar staat uit tot je hem aanzet en slaat direct op. Alleen Projecteigenaren en Projectbeheerders kunnen hem wijzigen; voor anderen is hij vergrendeld met de benodigde machtiging. Voor inschakelen is minstens één actief bereikbaarheidsbeleid in het project nodig, en zolang hij aan staat kan het laatste actieve beleid niet worden verwijderd of gearchiveerd. Bij het vastleggen van een incident dat al erkend of opgelost start blijft bereikbaarheidsbeleid optioneel, en incidenten vanuit monitoren, regels, workflows, formulieren of de API worden niet geraakt. Zolang deze aan staat heeft **Handmatig gemelde incidenten als bevestigd starten** geen effect, omdat elk handmatig gemeld open incident een bereikbaarheidsbeleid oproept. Via de API is dit het projectveld `requireOnCallPolicyWhenDeclaringIncident`.

## Gegevensbewaring

Opgeloste incidenten blijven tot iemand ze verwijdert, elk met zijn statustijdlijn, notities, feed en meldingslogboeken, waardoor de database van een druk project blijft groeien. **Incidenten → Instellingen → Gegevensbewaring** (`/dashboard/{projectId}/incidents/settings/data-retention`) verwijdert ze zodra ze lang genoeg zijn opgelost. De kaart **Opgeloste incidenten** vraagt om **Verwijderen na**: **Nooit**, waarmee elk project begint, of een periode van 30 dagen tot 3 jaar. De keuze wordt meteen opgeslagen, en een periode die meer verwijdert dan eerst vraagt eerst om bevestiging, met **Oude incidenten verwijderen**. De vraag zegt hoeveel incidenten er nu verdwijnen, zoals **Hiermee worden nu 4.512 incidenten verwijderd.** of **Nog niets is oud genoeg om te verwijderen.**; boven de 10.000 zegt ze dat de wijziging er meer dan zoveel verwijdert.

Elk uur wordt elk incident dat langer is opgelost dan die periode verwijderd, met alles wat erbij hoort: de statustijdlijn, notities, feed, eigenaren, meldingslogboeken en uitvoeringen van bereikbaarheidsdiensten, en de bestanden die aan de notities en de postmortem zijn toegevoegd. Een bestand blijft zolang iets anders het nog gebruikt, zoals een notitie van een ander incident. Verwijder je zelf een incident, dan gaan die bestanden op dezelfde manier mee. De periode telt vanaf de laatste statuswijziging van het incident, dus een incident dat een jaar open stond en vorige week is opgelost, blijft de hele periode. Een episode wordt verwijderd zodra ze even lang is opgelost en geen van haar incidenten meer over is. Statuspagina's tonen verwijderde incidenten niet meer, niets wat is verwijderd kan worden teruggehaald, en incidentnummers worden nooit opnieuw uitgegeven. Een project met jaren aan opgeloste incidenten haalt de achterstand in na een paar uurlijkse rondes.

Hoe lang geleden het ook is opgelost, een incident blijft:

- zolang het niet is opgelost;
- zolang **Incidenten met een voltooide postmortem bewaren** aanstaat en de postmortem in een van de **Postmortem-statussen die een incident bewaren** staat: **Voltooid**, tenzij je andere kiest. Voeg je eigen statussen toe die betekenen dat een postmortem is geschreven, zoals een status **Gepubliceerd**; **Niet nodig** bewaart niets, tenzij je die toevoegt. Die schakelaar staat op dezelfde kaart, staat standaard aan en vraagt om bevestiging voordat hij wordt uitgezet, net als het weghalen van een status. Zolang hij aanstaat, blijft ook een episode waarvoor een postmortem is geschreven;
- zolang het in een episode zit die nog open is, of korter geleden is opgelost dan de gekozen periode.

Alleen Projecteigenaars en Projectbeheerders kunnen deze instellingen wijzigen. In de API zijn het `incidentRetentionInDays` van het project, `0` voor **Nooit**, `keepIncidentsWithCompletedPostmortem` en `keepIncidentsInPostmortemStatusIds`, de id's van de postmortem-statussen die een incident bewaren, leeg voor de status **Voltooid**. Waarschuwingen hebben een eigen instelling: zie [Waarschuwingsregels en instellingen](/docs/alerts/settings#gegevensbewaring).

### Een limiet voor de hele server

Op een zelfgehoste server kan een hoofdbeheerder onder **Admin-dashboard → Instellingen → Server → Gegevensbewaring** alle projecten aan een limiet houden. De kaarten **Opgeloste incidenten** en **Opgeloste waarschuwingen** vragen er elk om **Maximaal bewaren**, de langste periode dat een project ze bewaart, projecten op **Nooit** inbegrepen, en om **Nieuwe projecten verwijderen na**, waarmee een nieuw project begint. Ze beginnen op **Geen limiet** en **Nooit**, dus er verandert niets tot een hoofdbeheerder een periode kiest, en het instellen van een limiet zegt eerst hoeveel projecten die raakt. Onder een limiet toont **Verwijderen na** in een project de periode dat het incidenten echt bewaart, met **Nooit** en de langere periodes vergrendeld en een regel zoals **Uw server bewaart opgeloste incidenten maximaal 1 jaar.** De eigen instelling van het project blijft bewaard, dus als de limiet wordt opgeheven, komt die terug. Zolang een project incidenten met een voltooide postmortem bewaart, blijven die ook onder de limiet.

> [!NOTE]
> Bij een zelfgehoste installatie hergebruikt PostgreSQL de ruimte die verwijderde rijen achterlaten, maar geeft die niet terug aan de schijf. Om de database na een grote eerste opschoning te verkleinen, voer je in een onderhoudsvenster `VACUUM FULL` uit op de grootste tabellen, omdat dat elke tabel vergrendelt terwijl het die herschrijft, of gebruik je `pg_repack`, dat dat niet doet.

## Regels die draaien als een incident wordt aangemaakt

**Incidenten → Regels** bevat acht regelmotoren, en **Incidenten → AI → Instellingen** er nog een, onder **Meer instellingen**: **AI-regels**. Ze doen allemaal hetzelfde werk — naar een incident kijken op het moment dat het wordt aangemaakt, en handelen als het overeenkomt — maar ze verschillen in wat ze doen en in hoe meerdere overeenkomende regels worden afgehandeld. Een tweede tabel daar onder **Meer instellingen**, **Postmortem-regels**, kijkt in plaats daarvan naar een incident wanneer het wordt opgelost: voor welke opgeloste incidenten OneUptime AI een postmortem opstelt, en welke sjablonen het concept mag volgen. Zie [Postmortem-analyses](/docs/incidents/postmortems#kiezen-welke-incidenten-een-concept-krijgen-en-met-welk-sjabloon).

```mermaid title="De regels waar een nieuw incident doorheen gaat, op volgorde"
flowchart TB
    created["Incident aangemaakt"] --> privacy["Privacyregels: privé of niet"]
    privacy --> owner["Eigenaarsregels: eigenaren toevoegen"]
    owner --> label["Labelregels: labels toevoegen"]
    label --> oncall["Bereikbaarheidsregels: beleid toevoegen"]
    oncall --> runbook["Runbook-regels: runbooks starten"]
    runbook --> execute["Bereikbaarheidsbeleid wordt uitgevoerd"]
```

Groeperings-, SLA-, herinnerings- en AI-regels werken ook op het nieuwe incident, elk op eigen houtje: zie elke regel hieronder.

- **Groeperingsregels** — groeperen verwante incidenten in episodes. Regels worden van boven naar beneden in de lijst geëvalueerd; sleep een regel om zijn plek te wijzigen. Hieronder uitgebreid behandeld.
- **Bereikbaarheidsregels** — voeren bereikbaarheidsbeleid uit voor overeenkomende incidenten. Hieronder uitgebreid behandeld.
- **Eigenaarsregels** — wijzen automatisch eigenaren toe.
- **Runbook-regels** — starten een [runbook](/docs/runbooks/index) als een incident overeenkomt.
- **AI-regels**, onder **AI** → **Instellingen** — welke nieuwe incidenten OneUptime AI onderzoekt en, zolang **Nieuwe incidenten automatisch herstellen** aanstaat, welke het herstelt, en hoe: met of zonder eerst te vragen, en de runbooks die OneUptime AI mag uitvoeren. Zonder regel wordt elk nieuw incident onderzocht, en hersteld zolang herstellen aanstaat. Een regel kan OneUptime AI ook laten wachten en alleen de incidenten laten onderzoeken die na zoveel minuten nog open zijn. Staat er een AI-onderzoek voor het incident in de wachtrij, dan begint het herstel zodra dat klaar is, met de analyse ervan bij de hand. Zie [AI SRE](/docs/ai/ai-sre).
- **Privacyregels** — bepalen of een overeenkomend incident privé is.
- **Labelregels** — zetten automatisch labels.
- **SLA-regels** — houden reactie- en oplostijden bij. Regels worden van boven naar beneden in de lijst geëvalueerd; sleep een regel om zijn plek te wijzigen.
- **Herinneringsregels** — herinneren de eigenaren van een incident regelmatig zolang het nog openstaat. Regels worden van boven naar beneden in de lijst geëvalueerd en de eerste overeenkomende regel wint; sleep een regel om zijn plek te wijzigen. De regel van een incident wordt opnieuw gezocht, en het wachten op de volgende herinnering begint opnieuw, als de ernst of de labels veranderen of als de schakelaar **Herinneringen sturen** wordt omgezet. De ernst en de labels opslaan die het al heeft — elke keer opslaan van de kaart **Incidentdetails** stuurt ze mee — laat de volgende herinnering waar ze was. Waarschuwingen werken op dezelfde manier.

> [!IMPORTANT]
> **De betekenis van volgorde is niet overal gelijk.** Groeperingsregels, SLA-regels en Reminder Rules worden op volgorde geëvalueerd, en hun lijsten worden door slepen geordend: een nieuwe regel wordt aan het eind toegevoegd. Bereikbaarheidsregels niet — elke overeenkomende regel gaat af. Ga er niet van uit dat één model voor alle negen geldt.

De pagina's **Bereikbaarheidsregels**, **Eigenaarsregels**, **Labelregels** en **Privacyregels** hebben tabbladen — een tabblad **Incidentregels** en een tabblad **Episoderegels**, elk met een eigen tabel. Stel het tabblad **Incidentregels** in, tenzij je specifiek episodes bedoelt. **Groeperingsregels**, **Runbook-regels**, **AI-regels**, **SLA-regels** en **Herinneringsregels** zijn enkele tabellen.

Eigenaars-, label- en privacyregels werken alleen op incidenten en episodes die worden aangemaakt nadat de regel bestaat. Om er een toe te passen op incidenten die er al zijn, gebruik je **Nu uitvoeren** op de rij van de regel, op haar eigen pagina, of vanuit de bulkacties van de tabel — zie [Regels uitvoeren op bestaande resources](/docs/configuration/run-rules-now). Bereikbaarheids-, runbook-, AI-, groeperings-, SLA- en herinneringsregels kunnen niet op bestaande incidenten worden uitgevoerd.

**Een nieuwe regel begint aan.** Een regel aanmaken vraagt niet of hij ingeschakeld moet zijn: hij begint ingeschakeld, precies zoals een regel die via de API of Terraform wordt aangemaakt, en elke andere schakelaar op het formulier begint zoals de API hem zou opslaan — **Eigenaren op de hoogte stellen** op een eigenaarsregel staat bijvoorbeeld aan. Om een regel te pauzeren zonder hem te verwijderen, zet je **Ingeschakeld** uit op het bewerkingsformulier; de lijst toont voor elke regel een groen label **Ingeschakeld** of een grijs label **Uitgeschakeld**. Groeperingsregels zijn de uitzondering: hun aanmaakformulier toont de schakelaar **Ingeschakeld**, al aan.

**Een regel noemt alleen gegevens van je project.** De monitoren, labels, ernstniveaus, het bereikbaarheidsbeleid, de rollen en teams die een regel kiest, zijn die van je project, en de mensen zijn de leden ervan — de kiezers van het formulier bieden niets anders aan. Regels die via de API, Terraform of een workflow worden opgeslagen, worden aan hetzelfde gehouden: een regel die een record uit een ander project noemt, een record dat niet bestaat, of iemand die geen lid is van het project, wordt geweigerd, en de fout noemt het veld en de id. Een regel bewerken controleert alleen wat de bewerking toevoegt, dus een regel die iemand noemt die het project inmiddels heeft verlaten, kan nog worden opgeslagen. Als een regel draait, voegt hij alleen de eigen teams van je project als eigenaar toe en roept hij alleen het eigen bereikbaarheidsbeleid van je project op.

### Wanneer de records worden verwijderd waartoe een regel beperkt is

Een regel die beperkt is tot bepaalde records, gaat nooit voor alle records gelden omdat die records worden verwijderd. Wanneer het laatste record in een van zijn lijsten wordt verwijderd, zoals zijn enige monitor, ernstniveau of label, of het enige runbook, de enige coderepository of de enige MCP-server die een AI-regel mag gebruiken, schakelt OneUptime de regel uit in dezelfde verwijdering, wie of wat er ook verwijdert. Een regel die een ander record in de lijst houdt, houdt zijn beperking, een regel die bewust met een lege lijst is opgeslagen, blijft zoals hij is, en een voorwaarde die een verwijderd record noemt, komt er gewoon niet meer mee overeen.

De rij van de regel toont dan **Beperkt tot verwijderde records** naast zijn status: welke lijst welke records verloor, en wanneer. Het bewerkformulier zegt hetzelfde boven waarop hij van toepassing is, en het auditlogboek legt de wijziging vast als gedaan door wie de records verwijderde. Om de regel weer te gebruiken, bewerk je hem om te kiezen waarop hij van toepassing is en schakel je hem daarna in. Hem inschakelen zoals hij is, vanuit de lijst of via de API, wordt geweigerd zolang de lijst leeg is; stuur via de API de lijst mee in dezelfde update, leeg als de regel voor alle records moet gelden.

Een regel die door een verwijdering is geleegd voordat OneUptime zulke regels uitschakelde, blijft zoals hij is: niets onderscheidt hem van een regel die bewust leeg is opgeslagen. De uitzondering is een regel waarvan de lijst nog records bevat die allemaal verwijderd zijn; de upgrade schakelt die uit en markeert hem op dezelfde manier. Als je monitoren, labels of ernstniveaus hebt verwijderd waartoe regels beperkt waren, bekijk dan de regels die voor alle records gelden.

## Label- en eigenaarsregels voor incidenten

**Incidenten → Regels → Labelregels** zet labels op nieuwe incidenten die overeenkomen, en **Eigenaarsregels** voegt er gebruikers en teams als eigenaar aan toe. **Waarschuwingen → Regels** en **Gepland onderhoud → Regels** hebben dezelfde twee pagina's en werken op dezelfde manier. Een regel aanmaken gaat in twee stappen: **Overeenkomst**, de voorwaarden waaraan een incident moet voldoen, en dan **Labels** (of **Eigenaren**), wat de regel toevoegt. Zijn **Naam** wordt ingevuld vanuit wat je kiest tot je zelf een naam typt, en de optionele **Beschrijving** (en het **Eigenaren op de hoogte stellen** van een eigenaarsregel) wacht onder **Meer velden**. Label-, eigenaars- en privacyregels kunnen ook op **Monitortype** letten: een incident komt overeen als een van zijn monitoren van dat type is.

**Een regel kan overnemen.** Onder **Toe te voegen labels** (of **Eigenaren**) bevat de ingeklapte sectie **Labels overnemen** (of **Eigenaren overnemen**) zes schakelaars die ook de labels (of eigenaren) doorgeven van de monitoren, hosts, Kubernetes-clusters, Docker-hosts, Podman-hosts en services van het incident. Een regel die overneemt, kan **Toe te voegen labels** leeg laten, en krijgt dan de naam van waarvan hij overneemt (_Labels overnemen van: monitoren, hosts_); een nieuwe regel die niets noemt en niets overneemt, kan niet worden opgeslagen — niet vanuit het formulier, en niet via de API of Terraform. Episoderegels, op het tabblad **Episoderegels**, hebben geen schakelaars om over te nemen. Op een eigenaarsregel voor incidenten of waarschuwingen eindigt **Eigenaren overnemen** met **Team van de maker**: van de teams die daar staan, wordt elk team waarin de persoon zit die het incident meldt of de waarschuwing aanmaakt, ook eigenaar.

Ook een eigenaarsregel voor incidenten kan bij teams horen: **Verantwoordelijke teams**, onder **Meer velden**, bepaalt wie de regel mag bewerken of verwijderen (alleen de leden van die teams en Projectbeheerders), niet wie de regel tot eigenaar maakt. Zie [Regels die bij teams horen](/docs/permissions/index#regels-die-bij-teams-horen).

**Oudere regels die niets toevoegen** — opgeslagen voordat OneUptime vroeg wat ze toevoegen — kunnen nog worden hernoemd, uitgezet of verwijderd, en de lijst markeert elk ervan met **Voegt niets toe**. [Label- en eigenaarsregels](/docs/configuration/label-and-owner-rules) behandelt het formulier stap voor stap.

## Groeperingsregels voor incidenten

**Incidenten → Regels → Groeperingsregels** (`/dashboard/{projectId}/incidents/settings/grouping-rules`) brengt verwante incidenten samen in één episode. Valt een database uit en openen 20 monitoren binnen vijf minuten incidenten, dan kan een regel alle 20 in één episode zetten die je team in één keer bevestigt en oplost. **Waarschuwingen → Regels → Groeperingsregels** doet hetzelfde voor waarschuwingen.

**Begin vanuit een sjabloon.** Een project zonder groeperingsregels ziet zeven kant-en-klare regels in plaats van de lege lijst; zodra er regels zijn, opent **Maken op basis van sjabloon** op de kaart dezelfde zeven. **Regel toevoegen** slaat er met één klik een op — ingeschakeld, aan het eind van de lijst, en geldend voor elk nieuw incident. Bewerk hem daarna zoals elke andere regel.

| Sjabloon                                             | Groepeert                                                  | Tijdvenster |
| ---------------------------------------------------- | ---------------------------------------------------------- | ----------- |
| **Incidenten van dezelfde monitor groeperen**        | Eén episode per monitor                                    | 30 minuten  |
| **Groepeer incidenten op dezelfde getroffen bron** | Eén episode per getroffen bron, ook over monitoren heen | 30 minuten  |
| **Incidenten groeperen die tegelijk gebeuren**       | Eén gedeelde episode, welke monitor ook                    | 10 minuten  |
| **Incidenten van verbonden services groeperen** | Eén episode voor services die elkaar aanroepen op de servicekaart | 30 minuten  |
| **Incidenten groeperen op ernst**                    | Eén episode per ernst                                      | 30 minuten  |
| **Herhalingen van hetzelfde incident groeperen**     | Eén episode per incidenttitel, getallen en hoofdletters genegeerd | 1 uur |
| **Flapperende incidenten samenvoegen** | Eén episode per monitor met 10 minuten oplosvertraging en 30 minuten heropeningsvenster | 30 minuten |

**Of beantwoord twee vragen.** **Aangepaste regel maken**, of de aanmaakknop van de kaart, opent een formulier dat al als werkende regel begint:

- **Groepering** — **Incidenten groeperen op**: **Monitor**, **Getroffen bron**, **Alles samen**, **Verbonden services**, **Ernst**, **Titel** of **Aangepast**. Aangepast voegt een stap **Groeperen op** toe met de zeven schakelaars achter de antwoorden: **Groeperen op monitor**, **Groeperen op ernst van incident**, **Groeperen op titel van incident**, **Groeperen op incidentlabels**, **Groeperen op monitorlabels**, **Groeperen op verbonden services** en **Groeperen op getroffen bron**. Labels groeperen op hun exacte set. **Alleen incidenten groeperen die kort na elkaar binnenkomen** staat standaard aan: een incident komt alleen in een episode als het binnen het tijdvenster van het vorige incident van de episode binnenkomt. Staat het uit, dan blijven overeenkomende incidenten in de open episode komen tot die is opgelost. **Naam** volgt het antwoord tot je zelf een naam typt, en **Ingeschakeld** staat aan.
- **Welke incidenten** — **Alle incidenten**, waar een nieuwe regel mee begint, groepeert elk nieuw incident. **Alleen incidenten die aan de voorwaarden voldoen** opent de voorwaarden die de regel inperken.

Al het andere wat een regel kan doen, is ingeklapt onder **Meer velden**, aan het eind van de stap **Groepering**, in drie groepen: **Bereikbaarheid en eigenaarschap** (het bereikbaarheidsbeleid dat wordt uitgevoerd als de regel een episode opent, **Episode-eigenaren**, en roltoewijzingen voor de episode), **Episodelevenscyclus** (op meer incidenten wachten voordat een episode wordt geopend — een schakelaar met een aantal — dan recent opgeloste episodes heropenen, wachten voordat een episode wordt opgelost, en stille episodes oplossen — elk een schakelaar met zijn minuten) en **Details** (de beschrijving van de regel, de sjablonen voor de titel en de beschrijving van de episode, episodes op statuspagina's tonen, en episodelabels). Ingeklapt noemt de kop wat erin zit, en elke instelling die een regel gebruikt, zegt waarop ze staat — "Bereikbaarheidsbeleid: 2", "Recent opgeloste episodes heropenen: 30 minuten" — dus een regel bewerken verbergt nooit wat hij doet. Het openen voegt geen stap toe: **Groeperingsregel voor incidenten maken** staat op **Welke incidenten**, de laatste stap. Het formulier voor waarschuwingen heeft geen instellingen voor statuspagina's of episoderollen.

Recent opgeloste episodes heropenen is de enige manier waarop een episode in haar lijst met statussen weer omhooggaat. Als er binnen het ingestelde aantal minuten een overeenkomend incident binnenkomt, zet OneUptime de opgeloste episode terug naar je aanmaakstatus en voegt het incident eraan toe. Niemand anders kan dat: een statuswijziging van een episode is net zo gebonden aan de volgorde van je incidentstatussen als die van een incident, of die nu via het dashboard, Slack, Microsoft Teams, de API of Terraform komt (zie [De volgorde is een echte beperking](/docs/incidents/states-and-severities#de-volgorde-is-een-echte-beperking-geen-weergavevoorkeur)). Het heropenen zet ook de incidenten van de episode niet terug: incidenten die al opgelost zijn, blijven opgelost. Groeperingsregels voor waarschuwingen heropenen waarschuwingsepisodes op dezelfde manier. Een heropende episode voert haar bereikbaarheidsbeleid opnieuw uit, net als een nieuwe.

**Incidenten die een regel toevoegt, worden samen gemeld.** De incidenten die een groeperingsregel in de 10 seconden nadat er een bij is gekomen aan een episode toevoegt, worden genoemd in één item in de feed van de episode, gedateerd op het moment dat het eerste ervan erbij kwam, en dat item wordt één keer in het Slack- of Microsoft Teams-kanaal van de episode geplaatst. Een storm van duizend incidenten is één bericht, geen duizend. Incidenten die je zelf toevoegt, of via de API of een workflow, worden geplaatst zodra je ze toevoegt. Groeperingsregels voor waarschuwingen melden de waarschuwingen die ze toevoegen op dezelfde manier.

**De oproepen van een nieuwe episode gaan voor.** Haar regels en oproepen worden meteen uitgevoerd, op de server die haar opende. Haar Slack- en Microsoft Teams-kanalen en haar bericht **Episode aangemaakt** worden daarna uitgevoerd in een achtergrondtaak, en elke worker voert een vast aantal van deze taken tegelijk uit (`RECORD_CREATED_FOLLOW_UP_CONCURRENCY`, standaard 20): in een storm wachten ze op hun beurt in de wachtrij, en oproepen wachten daar nooit. Een episode die is opgelost voordat haar taak wordt uitgevoerd, krijgt geen eigen kanaal; haar bericht **Episode aangemaakt** gaat nog steeds naar de kanalen die je regels noemen. Stopt die server halverwege (een deploy of een crash), dan neemt de taak het ongeveer een minuut later over. Die voert elke stap uit die niet af was, en een beleid dat al heeft opgeroepen, roept niet opnieuw op. Waarschuwingsepisodes doen hetzelfde.

**Verbonden services** groepeert incidenten op de [servicekaart](/docs/telemetry/topology), die OneUptime uit je traces tekent. Een incident komt in een open episode van de regel als een van zijn services — die eraan gekoppeld zijn onder **Getroffen resources**, en die aan zijn monitoren gekoppeld zijn — een service van een incident in die episode is, die aanroept of erdoor wordt aangeroepen, zodat de incidenten van een storing die zich naar zijn aanroepers verspreidt één episode delen. Verbonden betekent één aanroep verwijderd: twee services die alleen dezelfde database of externe API aanroepen, zijn niet verbonden. Een incident zonder service wordt gegroepeerd op zijn eerste monitor. De kolom **Groepering** in de lijst zegt "Incidenten van verbonden services delen één episode". Via de API en Terraform heet het `groupByConnectedServices`, ook op groeperingsregels voor waarschuwingen.

**Wachten op meer incidenten** houdt een los incident buiten een episode. Het staat uit tot je het aanzet, en vraagt dan hoeveel: **Een episode openen zodra 3 overeenkomende incidenten lopen**, van 2 tot 100. Zolang het aanstaat, opent een incident dat geen open episode van zijn groep vindt om in te komen, en geen opgeloste om te heropenen, geen episode: het wacht in zijn eentje en roept alleen op via zijn eigen bereikbaarheidsbeleid, zoals een incident waarop geen regel overeenkomt. Zodra er zoveel incidenten van de groep lopen, het binnenkomende meegeteld, opent de regel één episode met elk incident dat wachtte en het incident dat als laatste binnenkwam. De episode neemt haar titel, monitor en ernst over van het eerste daarvan en stijgt naar de hoogste ernst, en de incidenten daarna komen er zoals gewoonlijk in. Alleen incidenten die nog lopen tellen, dus een monitor die steeds uitvalt en herstelt, opent nooit uit zichzelf een episode, en zolang **Alleen incidenten groeperen die kort na elkaar binnenkomen** aanstaat, moeten ze bovendien binnen het venster daarvan na elkaar zijn binnengekomen. Combineer het met **Alles samen** om alleen een episode te openen bij een storing die meerdere monitoren tegelijk laat afgaan. Het werkt met elk antwoord op **Incidenten groeperen op**: met **Titel** krijgt een probleem een episode zodra het opnieuw afgaat terwijl het eerste nog open is. De kolom **Groepering** van de lijst zegt "Opent een episode zodra 3 overeenkomende incidenten lopen". Via de API en Terraform heet het `enableMinimumIncidentCount` en `minimumIncidentCount`, en op een groeperingsregel voor waarschuwingen `enableMinimumAlertCount` en `minimumAlertCount`.

> [!WARNING]
> Een incident dat wacht, roept alleen op via zijn eigen bereikbaarheidsbeleid. Is het **Bereikbaarheidsbeleid** van de regel het enige dat voor deze incidenten oproept, dan roept een los incident niemand op tot er genoeg van lopen.

De kolom **Groepering** van de lijst zegt wat elke regel doet — "Eén episode per monitor", "Nieuwe incidenten komen erbij zolang ze binnen 30 minuten na het vorige binnenkomen" — met een opmerking voor elke levenscyclusinstelling die aanstaat, voor het bereikbaarheidsbeleid dat hij uitvoert en voor het tonen van episodes op statuspagina's. **Overeenkomstcriteria** toont op welke incidenten hij van toepassing is, en **Status** of hij aanstaat.

**Episode-eigenaren** is één kiezer voor mensen en teams, geopend met **Eigenaar toevoegen**. Elke persoon of elk team dat je kiest, wordt eigenaar van elke episode die de regel opent: vermeld op de pagina **Eigenaren** van de episode en op de hoogte gesteld zoals elke andere eigenaar. Ze worden toegevoegd voordat Slack en Microsoft Teams van de episode horen, zodat een meldingsregel die vraagt wie eigenaar is van een episode, haar aanmaakbericht plaatst. Alleen de teams en leden van je project kunnen worden gekozen, en de API weigert een regel die een team uit een ander project noemt of iemand die geen lid is. Wie het project later verlaat, wordt overgeslagen, en wie een uitnodiging heeft die nog openstaat, wordt eigenaar van de episodes die worden geopend nadat diegene lid is geworden. Eigenaren gelden voor episodes die de regel opent nadat je hebt opgeslagen; episodes die hij eerder opende, houden de eigenaren die ze hebben.

:::details Regels die zijn opgeslagen met een standaard toegewezene
Regels die werden opgeslagen voordat het formulier om eigenaren vroeg, kunnen nog een standaardteam en -gebruiker hebben, waar het formulier vroeger om vroeg als Default Assign To Team en Default Assign To User. Niets in OneUptime toonde die standaard toegewezene, dus die maakte niemand verantwoordelijk. Een zo'n regel bewerken zegt dat op de ingeklapte kop van **Meer velden** — **Standaard toegewezene**, en een zin eronder die je vraagt het af te handelen — en het openen van de inklapsectie toont onder **Episode-eigenaren** een regel **Standaard toegewezene** die ze noemt: **Toevoegen als eigenaren** maakt ze eigenaar van de episodes die de regel vanaf dan opent, en **Verwijderen** laat de oude instelling vallen. Beide gelden zodra je opslaat. Tot iemand dat doet, houdt de regel haar: de API geeft haar nog terug als `defaultAssignToUser` en `defaultAssignToTeam`, en elke nieuwe episode draagt haar nog als `assignedToUser` en `assignedToTeam` zolang ze een lid en een van de teams van je project noemt, maar ze maakt niemand eigenaar en stuurt niemand een melding.
:::

## Bereikbaarheidsregels voor incidenten

**Incidenten → Regels → Bereikbaarheidsregels** (`/dashboard/{projectId}/incidents/settings/on-call-rules`) is waar je het oproepen automatisch maakt. De kaart, **Bereikbaarheidsregels incident**, zegt wat ze doen: automatisch bereikbaarheidsbeleid oproepen voor incidenten die overeenkomen, om te reageren of als waarnemers die op de hoogte blijven. De pagina heeft twee tabbladen: **Incidentregels** en **Episoderegels**.

Het aanmaakformulier heeft twee stappen:

:::steps
1. **Overeenkomst** — **Alle incidenten**, waar een nieuwe regel mee begint, of **Alleen incidenten die aan de voorwaarden voldoen**, dat de voorwaarden van de regel opent. Elke voorwaarde kiest een criterium — **Monitoren**, **Ernstniveaus van incidenten**, **Incident-labels**, **Monitorlabels**, **Incidenttitel**, **Incidentbeschrijving**, **Monitornaam** of **Monitorbeschrijving** — een operator en een waarde, en leest als een zin: "Als **Incidenttitel** `database` bevat", "En **Monitorlabels** heeft een van _Production_".
2. **Bereikbaarheidsbeleid** — het beleid dat deze regel oproept, en de **Naam** van de regel, daaruit ingevuld ("Platform on-call oproepen") totdat je zelf een naam typt; de **Beschrijving** wacht onder **Meer velden**. De regel begint ingeschakeld; het bewerkingsformulier voegt de schakelaar **Ingeschakeld** toe, en de lijst toont per regel een groen label **Ingeschakeld** of een grijs label **Uitgeschakeld**.
:::

Een regel roept op zodra een incident erop past. Om de regel in plaats daarvan op werktijden te laten wachten, beantwoord je **Wanneer moet deze regel oproepen?** onder **Meer velden** met **Alleen tijdens werktijden**. De **Werktijden** beginnen op maandag tot en met vrijdag, 09:00 tot 17:00, in je eigen tijdzone: kies andere dagen, een andere **Starttijd** of **Eindtijd**, of een andere **Tijdzone**, en een zin onder de keuze zegt wat er gebeurt. In de lijst toont de regel zijn tijden onder zijn naam. Een incident dat buiten die tijden past, krijgt een uitvoering die wacht, als **Wachten**, en niemand oproept; zodra de werktijden beginnen, roept het beleid zijn eerste escalatieregel op en escaleert het zoals gewoonlijk. Wordt het incident eerst bevestigd of opgelost, dan wordt niemand opgeroepen. Verandert het incident terwijl het wacht en past het nu op een regel die direct oproept, bijvoorbeeld omdat zijn ernstniveau is verhoogd, dan begint de uitvoering meteen met oproepen, en de feed van het incident zegt waarom.

Werktijden kunnen ook de feestdagen van een team weglaten: kies een feestdagenagenda bij **Feestdagen**, onder de tijden (zie [Bereikbaarheidsroosters](/docs/on-call/schedules)), en een incident dat op een van de feestdagen ervan past, wacht tot de volgende werkdag. Met werktijden van maandag tot en met vrijdag, 08:00 tot 16:00, in Europe/Copenhagen en een agenda met 25 december erin, wacht een incident van 17:00 op donderdag 24 december, en begint het oproepen om 08:00 op maandag 28 december. In de lijst zegt de regel onder zijn naam dat hij niet oproept op feestdagen. Via de API is de agenda de `workingHoursHolidayCalendarId` van de regel.

Werktijden die met de API, Terraform of de MCP-server worden geschreven, liggen op de dagen die ze noemen: de `startTime` en `endTime` van elk wekelijks venster moeten op zijn `startDay` en `endDay` in de `workingHoursTimezone` van de regel vallen, anders wordt de schrijfactie geweigerd met een `400` die het venster noemt en een tijd op de genoemde dag geeft om te sturen. Een weggelaten dag wordt afgeleid uit de tijd, en een nieuwe `workingHoursTimezone` die zonder de werktijden wordt geschreven, houdt de werktijden op de klok van die tijdzone, zoals het formulier doet. Bij het upgraden van OneUptime is elk opgeslagen venster waarvan de tijden op een andere dag vielen dan het noemde, en in geen enkele tijdzone op die dag, op hetzelfde tijdstip van de dag verplaatst naar de dag die het noemt, en dat is vermeld in de feed van elk bereikbaarheidsbeleid dat de regel oproept. Een venster dat een tijdzone kon verklaren, is gebleven zoals het was, zodat het oproept zoals voorheen: de regel toont **Werktijden te controleren** onder zijn naam, en zijn formulier zegt hoe het venster is opgeslagen. Kies de dagen die je bedoelt en sla daarna de regel op. Dit geldt ook voor regels voor waarschuwingen, waarschuwingsepisodes en incidentepisodes.

Een regel roept de mensen van zijn beleid op om te reageren: wie de oproep bevestigt, bevestigt het incident. Om een team op de hoogte te houden terwijl een ander reageert, zoals een toezichtsteam dat van elk kritiek incident moet horen, beantwoord je **De mensen van dit beleid oproepen als** onder **Meer velden** met **Waarnemers**. Hun oproep zegt dat ze waarnemers zijn, en wie hem bevestigt, zegt daarmee alleen dat hij hem heeft gezien: het incident wordt niet bevestigd, geen andere oproep stopt, en niemand wordt er de Incident Commander van. Hun oproep loopt door tot een van hen antwoordt of het incident is opgelost, en een Slack- of Microsoft Teams-regel die bereikbare responders in het kanaal van het incident uitnodigt, laat hen weg. In de lijst zegt de regel onder zijn naam dat hij als waarnemers oproept. Beleid dat de ene passende regel oproept om te reageren en een andere als waarnemers, roept op om te reageren.

Regels draaien wanneer een incident wordt gemeld, en opnieuw telkens wanneer zijn ernstniveau of labels veranderen terwijl het open is. Wordt het verhoogd naar een ernstniveau waarop een regel past, of krijgt het een label waarop er een past, dan roept het beleid van die regel op dat moment op, om te reageren of als waarnemers, en de feed van het incident zegt dat de regel er nu op past, en waarom. Beleid dat al over het incident heeft opgeroepen, roept niet nog eens op, tenzij het als waarnemers opriep en nu wordt gevraagd te reageren. Er wordt niets teruggedraaid wanneer het incident niet meer past, en een gewijzigde titel, beschrijving of monitor laat de regels niet opnieuw draaien.

Een regel kan bij teams horen. **Verantwoordelijke teams**, onder **Meer velden**, beperkt hem tot de teams die u kiest: alleen hun leden en Projectbeheerders kunnen hem bewerken of verwijderen, en alle anderen die regels zien, zien hem alleen-lezen. Een regel die bij geen enkel team hoort, kan worden gewijzigd door iedereen die bereikbaarheidsregels mag bewerken, en ook episoderegels kunnen bij teams horen. Zie [Regels die bij teams horen](/docs/permissions/index#regels-die-bij-teams-horen).

### Hoe overeenkomen wordt afgehandeld

De regels die de pagina zelf meebrengt, zijn het waard om je eigen te maken:

- Met twee of meer voorwaarden kies je **Voldoet aan alle** (elke voorwaarde moet waar zijn) of **Voldoet aan één** (één is genoeg). Een regel zonder voorwaarden komt met elk incident overeen.
- Een lijstcriterium — **Monitoren**, **Ernstniveaus van incidenten**, **Incident-labels**, **Monitorlabels** — gebruikt **Heeft een van**, **Heeft alle** of **Heeft geen van** de waarden die je kiest.
- Een tekstcriterium — de titel en de beschrijving van het incident, de namen en beschrijvingen van zijn monitoren — gebruikt **Bevat**, **Bevat niet**, **Is gelijk aan**, **Is niet gelijk aan**, **Begint met** of **Eindigt met**, zonder op hoofdletters te letten, of **Komt overeen met patroon** / **Komt niet overeen met patroon** voor een reguliere expressie zonder onderscheid tussen hoofdletters en kleine letters of een jokerteken `*`. Een nieuwe tekstvoorwaarde begint op **Bevat**.
- **Alle overeenkomende regels gaan af.** Er is geen prioriteit en geen kortsluiting.
- Het beleid dat daadwerkelijk wordt uitgevoerd, is de vereniging van het beleid van elke overeenkomende regel plus elk beleid dat met de hand of door een sjabloon aan het incident is gehangen, ontdubbeld zodat elk beleid hoogstens één keer draait. Roepen twee overeenkomende regels hetzelfde beleid op, dan roept het op zodra een van beide het toelaat: direct wint van werktijden.

> [!NOTE]
> Ernst is hier een criterium en nergens anders. Een incidenternst heeft geen bereikbaarheidsveld — "Kritiek incident" kiezen roept op zichzelf niemand op. Wil je dat de ernst het oproepen stuurt, schrijf dan een bereikbaarheidsregel die erop filtert.

## Bereikbaarheidsbeleid rechtstreeks koppelen

Regels zijn niet de enige route. Elk incident heeft een eigen lijst met bereikbaarheidsbeleid, die verschijnt als het veld **Bereikbaarheidsbeleid** in de stap **Bereikbaarheid en rollen** van de meldwizard en in de stap **Bereikbaarheid** van een incidentsjabloon. De beschrijving zegt wanneer het wordt opgeroepen: zodra het incident is gemeld.

Als een incident wordt aangemaakt, voert OneUptime de labelregels uit, dan de bereikbaarheidsregels (die hun overeenkomende beleid in de lijst van het incident samenvoegen), dan de runbook-regels — en als de resulterende lijst niet leeg is, wordt elk beleid erin uitgevoerd. De uitvoeringen lopen parallel en worden onafhankelijk afgehandeld, dus als één beleid mislukt, stopt dat de andere niet. Elke uitvoering wordt gemarkeerd met het incident dat haar startte en met het meldingsgebeurtenistype voor een aangemaakt incident.

Om te zien wat er gebeurde, open je het incident en kies je **Bereikbaarheidsuitvoeringen** in het zijmenu (`/dashboard/{projectId}/incidents/{incidentId}/on-call-policy-execution-logs`).

## Incidenten aansturen vanuit workflows

Workflow-triggers voor incidenten zijn niet met de hand geschreven — OneUptime genereert ze uit de datamodellen, dus elk model uit de incidentfamilie krijgt de componenten **Bij aanmaken: X**, **Bij bijwerken: X**, **Bij aanmaken of bijwerken: X** en **Bij verwijderen: X**, genoemd naar de enkelvoudige naam van het model. De belangrijkste zijn **Bij aanmaken: Incident**, **Bij bijwerken: Incident**, **Bij aanmaken of bijwerken: Incident** en **Bij verwijderen: Incident**. Je vindt ze in het paneel **Trigger toevoegen** op `/dashboard/{projectId}/workflows`, onder **OneUptime-resources** → **Incident**; de eerste twee staan ook onder **Populair**.

Dezelfde generatie geeft je triggers voor de configuratie zelf: **Bij aanmaken: Status incident**, **Bij bijwerken: Ernst van incident**, **Bij aanmaken: Incidentsjabloon**, **Bij aanmaken: Notitiesjabloon voor incidenten**, **Bij aanmaken: Statustijdlijn van incident**, **Bij aanmaken: Openbare incidentnotitie**, **Bij aanmaken: Interne incidentnotitie**, **Bij aanmaken: Bereikbaarheidsregel voor incidenten**, **Bij aanmaken: Incidentrol**, **Bij aanmaken: Incidentlid** en meer. Elk model krijgt ook bijpassende actiecomponenten — **Incident zoeken (één record)**, **Incident aanmaken (één record)**, **Incident bijwerken (één record)**, **Incident verwijderen (één record)** en hun tegenhangers voor meerdere rijen — dus een trigger en een actie met vergelijkbare namen staan naast elkaar in dezelfde categorie. **Bij aanmaken: Incident** start een workflow; **Incident aanmaken (één record)** opent een incident.

Een paar details die ertoe doen als je ze aansluit:

- **Bij bijwerken: X** neemt een optioneel argument **Velden om te volgen** dat de trigger beperkt tot updates die specifieke velden wijzigen, waarin ze ook veranderen: een schakelaar die wordt uitgezet of een veld dat wordt gewist, telt ook. Een veld dat wordt opgeslagen met de waarde die het al heeft, is geen wijziging, dus een bewerkingsformulier dat het bij elke keer opslaan terugstuurt, wekt de workflow niet. Laat het leeg om bij elke wijziging af te gaan. Komt een update binnen zonder vastlegging van welke velden veranderden, dan wordt het filter overgeslagen en draait de workflow toch.
- **Bij aanmaken of bijwerken: X** draait één keer voor elk nieuw record en één keer voor elke update die zijn eigen **Velden om te volgen** doorlaat, zodat één workflow beide afhandelt. Naast het record geeft hij `what-happened` door: `created` of `updated`.
- **Bij aanmaken: X**, **Bij bijwerken: X** en **Bij aanmaken of bijwerken: X** nemen een verplicht argument **Velden om door te geven**; **Bij verwijderen: X** neemt geen argumenten.
- Alle vier hebben één uitgangspoort **Succes**, en elk accepteert een ID-argument zodat je de workflow met de hand op één record kunt uitvoeren.
- Namen komen van de enkelvoudige naam van het model, niet van de tabelnaam — daarom zie je **Bij aanmaken: Eigenaarsteam van incident** en **Bij aanmaken: Eigenaarsgebruiker van incident** in plaats van namen in de vorm van tabellen.
- Er zijn geen triggers voor de definities van aangepaste incidentvelden. Dat model is het enige lid van de incidentfamilie waarvoor workflows zijn uitgeschakeld.

Om de rest van de workflow te bouwen, zie [Een workflow maken](/docs/workflows/authoring) en [Workflow-variabelen](/docs/workflows/variables).

## Wat je hierna leest

:::cards
- [Een incident melden](/docs/incidents/declaring-incidents): Waar sjablonen, aangepaste velden en rollen verschijnen terwijl je meldt.
- [Incidentstatussen en ernstniveaus](/docs/incidents/states-and-severities): De instellingenpagina's voor statussen en ernstniveaus, en wat de vlaggen doen.
- [Gekoppelde waarschuwingen](/docs/incidents/linked-alerts): Wat de schakelaars voor gekoppelde waarschuwingen met de waarschuwingen van een incident doen.
- [Workflows – Overzicht](/docs/workflows/index): Automatiseer bovenop de incidenttriggers.
:::
