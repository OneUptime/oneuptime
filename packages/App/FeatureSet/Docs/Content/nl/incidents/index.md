# Incidenten – Overzicht

Een incident is het dossier van waaruit je team werkt als er iets stukgaat: wat er getroffen is, hoe erg het is, hoe ver de respons staat, wie de eigenaar is, en alles wat er onderweg wordt opgeschreven. Eén melden roept de juiste bereikbaarheidsrotatie op, laat de eigenaren het weten en zet — als je dat wilt — de storing op je statuspagina, zodat klanten weten dat je ermee bezig bent. Twijfel je of een probleem een incident of een waarschuwing is? [Welke gebruik ik?](/docs/introduction/which-one#incident-waarschuwing-of-een-ander-soort-probleem) zet ze naast elkaar.

:::cards
- [Een incident melden](/docs/incidents/declaring-incidents): Met de hand, vanuit een sjabloon, vanuit een monitor, via de API of via een formulier.
- [Incidentstatussen en ernstniveaus](/docs/incidents/states-and-severities): De levenscyclus, en wat bevestigen en oplossen doen.
- [Incidentnotities, eigenaren en feed](/docs/incidents/notes-owners-and-feed): Updates voor klanten en voor je team, en wie ervan hoort.
- [Gekoppelde waarschuwingen](/docs/incidents/linked-alerts): Koppel de waarschuwingen die een storing opleverde aan het incident dat ze verklaart.
- [Episodes](/docs/incidents/episodes): Groepeer samenhangende incidenten en werk eraan als één geheel.
- [Postmortem-analyses](/docs/incidents/postmortems): Schrijf op wat er gebeurde en publiceer het op je statuspagina.
- [Incidentinstellingen en automatisering](/docs/incidents/settings): Sjablonen, aangepaste velden, rollen, metingen en regels.
:::

## In één oogopslag

- **Een eigen product** — open **Incidenten** vanuit het menu **Producten** in de bovenbalk; de lijst staat op `/dashboard/{projectId}/incidents`.
- **Drie vooraf aangemaakte statussen** — **Geïdentificeerd**, **Bevestigd** en **Opgelost** worden voor elk nieuw project aangemaakt. Je kunt er zelf statussen bij zetten; de drie vooraf aangemaakte statussen kun je hernoemen en een andere kleur geven, maar nooit verwijderen.
- **Drie vooraf aangemaakte ernstniveaus** — **Kritiek incident**, **Belangrijk incident** en **Klein incident**. Een ernst is een label met een kleur en een volgorde — het heeft geen eigen gedrag.
- **Vijf manieren om binnen te komen** — de wizard **Incident melden**, **Maken op basis van sjabloon**, een criteriaregel van een monitor, `POST /api/incident`, of een [formulier](/docs/forms/index) dat iedereen met de link kan invullen.
- **Genummerd per project** — elk incident krijgt een incidentnummer uit een teller per project, getoond met het voorvoegsel van je project: `INC-42` in een nieuw project, of `#42` zonder voorvoegsel. Het nummer staat vóór de titel van het incident, op zijn pagina's, in het browsertabblad, in de zoekfunctie en in de dialoogvensters erover, zodat incidenten met dezelfde titel uit elkaar te houden zijn.
- **Twee soorten notities** — privénotities (interne notities) voor je team, openbare notities voor de abonnees van de statuspagina.
- **Waarschuwingen worden aan incidenten gekoppeld** — koppel de waarschuwingen die bij een incident horen, of meld een incident rechtstreeks vanuit waarschuwingen — vanuit een lijst met waarschuwingen of vanuit de pagina van een waarschuwing — en bevestig ze meteen. Zie [Gekoppelde waarschuwingen](/docs/incidents/linked-alerts).
- **De instellingen staan onder Incidenten, niet onder Projectinstellingen** — statussen, ernstniveaus, sjablonen, aangepaste velden en de regelmotoren staan allemaal onder **Incidenten → Instellingen** en **Incidenten → Regels**.

## Hoe het werkt

Je kunt een incident om drie uur 's nachts met de hand melden, of een monitor het laten melden op het moment dat zijn criteria overeenkomen. Hoe dan ook is het incident hetzelfde object, met dezelfde levenscyclus en achteraf hetzelfde papieren spoor.

```mermaid title="Van een probleem naar een gecoördineerde respons"
flowchart TB
    subgraph ways["Vijf manieren om binnen te komen"]
        direction LR
        wizard["Wizard"]
        template["Sjabloon"]
        monitor["Monitor"]
        api["API"]
        form["Formulier"]
        wizard ~~~ template ~~~ monitor
        api ~~~ form
    end
    ways --> incident["Nieuw incident"]
    incident --> rules["Incidentregels<br/>worden<br/>uitgevoerd"]
    rules --> oncall["Bereikbaarheidsbeleid<br/>roept op"]
    rules --> owners["Eigenaren<br/>krijgen<br/>een melding"]
    rules --> pages["Statuspagina's<br/>worden<br/>bijgewerkt"]
    oncall --> feed["Incidentfeed"]
    owners --> feed
    pages --> feed
```

### 1. Het wordt gemeld

Vijf routes leiden naar hetzelfde object:

- **By hand** — klik in de incidentenlijst op **Incident melden**. Dat opent de wizard **Nieuw incident melden**, drie stappen lang: **Incidentdetails**, **Getroffen middelen**, **Bereikbaarheid en rollen**. De eerste stap vraagt om een titel, een ernst en een beschrijving, met wat de meeste incidenten nooit nodig hebben ingeklapt onder **Meer velden**. Alleen de eerste stap vraagt om iets wat je moet beantwoorden: **Volgende** loopt de rest door, en **Incident melden** staat op de samenvatting aan het eind.
  - **Vanuit waarschuwingen** — **Incident melden** op een selectie waarschuwingen, of in de kop van één waarschuwing, opent dezelfde wizard, vooraf ingevuld vanuit de waarschuwingen, koppelt ze aan het nieuwe incident en bevestigt ze, tenzij je het vakje uitvinkt, zodat ze niet verder escaleren — zie [Gekoppelde waarschuwingen](/docs/incidents/linked-alerts).
  - **Vanuit AI vragen** — vraag in [AI vragen](/docs/ai/ask-ai) om een incident: het meldt dat als jou, gekoppeld aan de resource op wiens pagina je het vroeg, zoals die van een host. Om een probleem vast te leggen dat iemand al afhandelt, of dat al voorbij is, vraag je het al bevestigd of opgelost: het begint in die status en roept niemand op — zie [Al bevestigd of opgelost gemeld](/docs/incidents/declaring-incidents#al-bevestigd-of-opgelost-gemeld).
- **Vanuit een sjabloon** — klik op **Maken op basis van sjabloon** en kies een opgeslagen **Incidentsjabloon**. Sjablonen vullen vooraf de titel, beschrijving, ernst, beginstatus, middelen, het bereikbaarheidsbeleid, de eigenaren en de labels in.
- **Vanuit een monitor** — een criteriaregel van een monitor met de schakelaar "een incident melden" aan maakt het incident automatisch aan op het moment dat de filters overeenkomen. Titels en beschrijvingen ondersteunen daar `{{variable}}`-sjablonen.
- **Via de API** — `POST /api/incident` met een API-sleutel. De server vult `declaredAt`, de aanmaakstatus en het incidentnummer voor je in.
- **Via een formulier** — iemand buiten je team vult een formulier in dat je als link hebt gedeeld, zonder OneUptime-account. Het incident wordt gemeld verborgen voor statuspagina's, vanuit het incidentsjabloon van het formulier als het er een heeft. Zie [Formulieren](/docs/forms/index).

Workflows openen ook incidenten: de [Huntress](/docs/integrations/huntress)-workflow maakt van elk incidentrapport dat zijn SOC stuurt één incident, dat het bereikbaarheidsbeleid oproept dat je kiest. Zie [Een incident melden](/docs/incidents/declaring-incidents) voor de doorloop veld voor veld.

### 2. De juiste mensen horen het

Bij het aanmaken voert OneUptime de automatisering uit die je hebt ingesteld: privacyregels, eigenaarsregels, labelregels, bereikbaarheidsregels en runbook-regels. Al het bereikbaarheidsbeleid dat aan het incident hangt — met de hand, vanuit een sjabloon, of toegevoegd door een overeenkomende bereikbaarheidsregel — wordt parallel uitgevoerd.

Eigenaren krijgen een melding via de kanalen die ieder van hen heeft aangezet in **Gebruikersinstellingen → Meldingsinstellingen**: e-mail, sms, spraakoproep, push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost of webhook. Heeft een incident helemaal geen eigenaren, dan gaat de melding naar de Projecteigenaren in plaats van verloren te gaan.

Is het incident zichtbaar op een statuspagina en staan meldingen aan abonnees aan, dan horen de abonnees het ook: de abonnees van elke statuspagina die een van zijn monitoren toont, of alleen die van de pagina's waartoe je het hebt beperkt. Zie [Eén statuspagina per doelgroep](/docs/status-pages/one-status-page-per-audience) om elke doelgroep een eigen statuspagina te geven.

> [!NOTE]
> Meldingen worden door een geplande taak verstuurd die elke minuut draait, dus reken op maximaal ongeveer een minuut vertraging in plaats van een directe verzending.

### 3. Je team werkt eraan

Responders bevestigen het incident, voegen getroffen middelen toe, koppelen de waarschuwingen die erbij horen, voeren runbooks uit, wijzen incidentrollen toe en schrijven op wat ze te weten komen — privénotities voor het team, openbare notities voor klanten, plus de pagina's **Hoofdoorzaak** en **Herstel** zodra het beeld duidelijker wordt. Alles wat ze doen komt in de **Incidentfeed** op de pagina **Overzicht** terecht.

### 4. Het wordt opgelost

Een klik op **Oplossen** zet het incident in de opgeloste status, legt dat vast in de statustijdlijn, stopt de duurklok, geeft de monitoren vrij die het vasthoudt en haalt het incident uit het actieve deel van elke statuspagina waarop het stond. Verder hoeft er niets te veranderen — een statuspagina toont alleen incidenten in een status boven de opgeloste status. Zie [Wat oplossen doet](/docs/incidents/states-and-severities#wat-oplossen-doet).

Daarna kun je een [postmortem](/docs/incidents/postmortems) schrijven en het eventueel op de statuspagina publiceren.

## Kernbegrippen

Een handvol woorden komt op elke andere pagina in deze sectie terug. Zet die eerst op een rij. De woorden die in heel OneUptime worden gebruikt, staan in de [Woordenlijst](/docs/introduction/glossary).

| Begrip                 | Wat het betekent                                                                                                                                    |
| ---------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Incident**           | Het dossier zelf — titel, beschrijving, ernst, huidige status, getroffen middelen en alles wat er tijdens de respons op wordt geschreven.            |
| **Incidentstatus**     | Waar het incident in zijn levenscyclus staat. Een rij van het project met een naam, kleur en `order`, plus de vlaggen die er betekenis aan geven.    |
| **Incidenternst**      | Hoe erg het is. Een rij van het project met een naam, kleur en `order`. Puur een indeling — niets in het product behandelt één ernst apart.          |
| **Incidentnummer**     | Een teller per project, getoond als `#42`, of met een voorvoegsel dat je instelt, als `INC-42`.                                                      |
| **Getroffen middelen** | De monitoren, hosts, Kubernetes-clusters, Docker-hosts, services en andere infrastructuur die je aan het incident koppelt.                          |
| **Openbare notitie**   | Een update geschreven voor de lezers en abonnees van de statuspagina. Hij verschijnt op de tijdlijn van de statuspagina.                           |
| **Privénotitie**       | Een interne notitie (het model `IncidentInternalNote`) voor het team dat reageert. Hij komt nooit op een statuspagina terecht.                      |
| **Eigenaar**           | Een gebruiker of team dat verantwoordelijk is voor het incident. Eigenaren krijgen een melding als het wordt aangemaakt, als er notities worden geplaatst en als de status verandert. |
| **Incidentfeed**       | De activiteitentijdlijn waaraan alleen wordt toegevoegd, op het **Overzicht** van het incident, met statuswijzigingen, notities, eigenaarswijzigingen, uitgevoerde regels en meldingen. |
| **Statustijdlijn**     | Het overzicht van in welke status het incident stond, wanneer en hoe lang — met de meldingsstatus voor abonnees bij elke overgang.                   |
| **Gekoppelde waarschuwing** | Een waarschuwing die als onderdeel van de respons aan het incident is gekoppeld. Een waarschuwing kan aan meer dan één incident gekoppeld zijn, en houdt haar eigen status. |

## De drie statussen die OneUptime voor elk project aanmaakt

Bij het aanmaken van een project maakt OneUptime precies drie incidentstatussen aan, in deze volgorde:

```mermaid title="De statussen waarmee elk nieuw project begint"
stateDiagram-v2
    direction TB
    [*] --> Identified: gemeld
    Identified --> Acknowledged: Bevestigen
    Identified --> Resolved: Oplossen
    Acknowledged --> Resolved: Oplossen
    Resolved --> [*]
```

| Status           | Volgorde | Kleur              | Wat het betekent                                                          |
| ---------------- | -------- | ------------------ | ------------------------------------------------------------------------- |
| **Geïdentificeerd**   | 1        | Rood (`#fd625e`)   | De status waarin een gloednieuw incident belandt. Dit is de aanmaakstatus. |
| **Bevestigd**    | 2        | Geel (`#ffbf53`)   | Iemand heeft het incident opgepakt en werkt eraan.                        |
| **Opgelost**     | 3        | Groen (`#2ab57d`)  | Het incident is voorbij. Oplossen is wat het van je statuspagina haalt.   |

De namen zijn alleen labels — wat het gedrag echt bepaalt, zijn drie booleans op de statusrij: `isCreatedState`, `isAcknowledgedState` en `isResolvedState`. Een project heeft één status met elke vlag.

Dat onderscheid doet er meer toe dan het lijkt:

- `isCreatedState` bepaalt waar een nieuw incident begint. Is er bij het aanmaken geen status expliciet gekozen, dan zoekt OneUptime de aanmaakstatus van het project en gebruikt die.
- `isAcknowledgedState` en `isResolvedState` markeren de bevestigde en de opgeloste status. Waar de status van een incident ten opzichte daarvan staat, stuurt de knoppen **Bevestigen** en **Oplossen** in de kop van het incident, de twee statistiektegels op het **Overzicht** van het incident en de teller **Actieve incidenten** in het zijmenu: een incident in de bevestigde status of een latere status is bevestigd, en een incident in de opgeloste status of een latere status is opgelost.
- **Actieve incidenten** is puur gedefinieerd als "de huidige status staat boven de opgeloste status". Een eigen status die je boven de opgeloste status toevoegt, is dus actief; een status die je erna plaatst, telt als opgelost, net als de opgeloste status zelf.

> [!NOTE]
> De eerste vooraf aangemaakte status heet **Geïdentificeerd**, ook al noemen verschillende beschrijvingen in het product hem nog de aanmaakstatus ("created"). Zoek je "Created" in de statuslijst van je project, dan is dat de rij met de naam **Geïdentificeerd**.

Je kunt eigen statussen toevoegen onder **Incidenten → Instellingen → Statussen en ernst → Status incident**. Een nieuwe status wordt net boven de opgeloste status toegevoegd, en je sleept de rijen om ze anders te ordenen; de kolom **Telt als** laat zien waarvoor een incident in elke status telt — niet bevestigd, bevestigd of opgelost. De drie statussen met een vlag hebben het label **Ingebouwd**: ze houden hun volgorde en kunnen niet worden verwijderd, maar je kunt ze hernoemen, een andere kleur geven en verplaatsen, en daarom leest de interface statusnamen dynamisch.

De volgorde wordt afgedwongen en is niet cosmetisch: een incident kan niet naar een status gaan die eerder in de volgorde staat dan zijn huidige status. Alle details staan in [Incidentstatussen en ernstniveaus](/docs/incidents/states-and-severities).

## De drie ernstniveaus die OneUptime voor elk project aanmaakt

Elk nieuw project krijgt ook drie ernstniveaus:

| Ernst                 | Volgorde | Kleur                    | Wat het betekent                                             |
| --------------------- | -------- | ------------------------ | ------------------------------------------------------------ |
| **Kritiek incident** | 1        | Donkerrood (`#b70400`)   | Zeer grote impact op klanten, die een directe respons vraagt. |
| **Belangrijk incident**    | 2        | Rood (`#fd625e`)         | Aanzienlijke impact, die meestal een directe respons vraagt.  |
| **Klein incident**    | 3        | Geel (`#ffbf53`)         | Kleine impact, meestal binnen werktijd af te handelen.        |

Ernstniveaus hebben `name`, `description`, `color` en `order`, en verder niets. Er zijn geen vlaggen, en geen enkel codepad behandelt "Kritiek incident" anders dan een andere rij. Ernst is hoe mensen triëren, en het is beschikbaar als criterium wanneer je bereikbaarheidsregels schrijft — maar een ernst kiezen roept op zichzelf niemand op.

Bewerk of voeg ernstniveaus toe onder **Incidenten → Instellingen → Statussen en ernst → Ernst van incident**. De volledige vooraf ingevulde beschrijvingen staan in [Incidentstatussen en ernstniveaus](/docs/incidents/states-and-severities).

## Waar incidenten in het dashboard staan

Open **Incidenten** vanuit het menu **Producten** in de bovenbalk. Het zijmenu is in secties ingedeeld:

| Sectie         | Wat je daar doet                                                                                                                                                           |
| -------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Overzicht**  | **Alle incidenten**, **Actieve incidenten**, **Postmortem-analyses** en **Actiepunten** — de tweede draagt een rode badge met het aantal incidenten in een status boven de opgeloste status, de derde toont het postmortem van elk incident, om te filteren op eigenaar, ernst of status, en de vierde toont de actiepunten van alle postmortems, met de vroegste deadline bovenaan. Zie [Postmortem-analyses](/docs/incidents/postmortems#alle-actiepunten-zien). |
| **Episoden**   | Incidentepisodes, een aparte groeperingsfunctie met eigen pagina's.                                                                                                       |
| **AI**         | **Inzichten**, **Activiteit**, **Instellingen**: wat OneUptime AI van je incidenten heeft geleerd en alles wat het ervoor heeft gedaan, en wat het zelf mag doen — met de regels voor welke incidenten het onderzoekt en herstelt. Zie [AI SRE](/docs/ai/ai-sre). |
| **Werkruimte** | De chatwerkruimten die dit project heeft gekoppeld: **Slack**, **Microsoft Teams**, **Mattermost** en **Matrix**, elk met zijn meldingsregels voor incidenten. Is er geen gekoppeld, dan staat hier **Werkruimte koppelen**, een pagina die elk ervan toont en hoe je het koppelt. |
| **Regels**     | De regelmotoren: **Alle regels**, **Groeperingsregels**, **Bereikbaarheidsregels**, **Eigenaarsregels**, **Runbook-regels**, **Privacyregels**, **Labelregels**, **SLA-regels**, **Herinneringsregels**, en dan **Auditlogboeken**: wie er een heeft gemaakt, gewijzigd of verwijderd, en wanneer. |
| **Instellingen** | **Statussen en ernst**, **Sjablonen en notities**, **Velden en workflow**, **Nummering**, **Gegevensbewaring**. |

**Overzicht** en **Episoden** staan open; **AI**, **Werkruimte**, **Regels**, **Instellingen** en **Ontwikkelaars** zijn standaard ingeklapt, zodat het menu opent op de lijsten die je elke dag gebruikt. Klik op de titel van een sectie om die uit te klappen en de pagina's te vinden waar de rest van deze documentatie naar verwijst; een sectie gaat ook vanzelf open wanneer je op een van haar pagina's bent. De incidentconfiguratie staat niet onder de projectinstellingen; die staat helemaal hier.

De incidentenlijst zelf toont **Incidentnummer**, **Titel**, **Status**, **Ernst**, **Bevestigd door** (wie dat deed, met het tijdstip onder de aanwijzer), **Getroffen resources**, **Verklaard**, **Opgelost** (het moment van oplossen; de kolom is verborgen tot u hem aanzet bij **Kolommen** in het menu **⋯** van de lijst), **Duur**, **Labels** en **Eigenaren**. Het menu **⋯** aan het eind van de rij van elk incident biedt **Bevestigen** en **Oplossen** zolang het incident die stap kan zetten, **Status wijzigen**, **Ernst wijzigen**, **Aan mij toewijzen** totdat je de eigenaar bent, en **Eigenaar toevoegen** om het aan iemand anders over te dragen. Selecteer meerdere incidenten om hetzelfde met allemaal tegelijk te doen.

## Wat elke pagina van een incident toont

Open een incident en zijn eigen zijmenu groepeert de pagina's zo:

| Sectie van het zijmenu | Pagina's                                                                                  |
| ---------------------- | ----------------------------------------------------------------------------------------- |
| **Overzicht**          | **Overzicht**, **Statustijdlijn**, **SLA**                                                |
| **Onderzoek**          | **Beschrijving**, **Hoofdoorzaak**, **Herstel**, **Runbooks**, **Postmortem**, **Gekoppelde waarschuwingen** |
| **Team**               | **Rollen**, **Bereikbaarheidsuitvoeringen**, **Eigenaren**                                |
| **Meldingen**          | **Meldingslogboeken**, **AI-activiteit** — ingeklapt tot je op **Meldingen** klikt         |
| **Notities**           | **Privénotities**, **Openbare notities**                                                  |
| **Ontwikkelaars**      | **Terraform**, **Crossplane**, **API**, **CLI**, **AI-assistenten** — ingeklapt tot je op **Ontwikkelaars** klikt |
| **Geavanceerd**        | **Aangepaste velden**, **Instellingen**, **Auditlogboeken**, **Incident verwijderen** — ingeklapt tot je op **Geavanceerd** klikt |

Wat elke pagina bevat:

- **Overzicht** — de respons in één oogopslag. De kop noemt de **Incidentcommandant** — wie de primaire rol van je project in **Incidentrollen** heeft — en de **Eigenaren** van het incident, teams eerst. Zolang niemand die rol heeft en het incident open is, staat op die plek **Toewijzen**, dat er direct onder een lijst van de mensen in je project opent: klik op iemand om die de rol te geven, en de kop en **Incidentrollen** noemen die meteen. Een opgelost incident toont **Niet toegewezen**. Zolang het incident open is, draagt de naam van de commandant de rol over: wijs ernaar en er verschijnt een potlood na de naam van de rol, er komt een ring om de naam en eronder verschijnt **Klik om opnieuw toe te wijzen**. Klik erop, of druk erop op Enter, en dezelfde lijst opent onder de naam, met de persoon die de rol heeft aangevinkt: wie u kiest, neemt de rol in één stap over, en de kop, **Incidentrollen** en de feed tonen het meteen. Een rol overdragen wordt aangeboden aan wie de rollen van het incident mag wijzigen: de rollen **Projecteigenaar**, **Projectbeheerder**, **Projectlid**, **Incidentbeheerder** en **Incidentlid**, of **Edit Incident Member** in een aangepaste rol, wanneer hun toestemming dit incident bereikt. Voor ieder ander is de naam gewone tekst. **Opnieuw toewijzen** op de kaart **Incidentrollen** draagt elke rol van het incident op dezelfde manier over, en vereist dezelfde toestemming. Onder de kop toont de tegel **Verklaard** wanneer het incident werd gemeld, hoe lang na het begin van de impact als dat is vastgelegd, en door wie; daarna volgen de tijd tot bevestiging en de tijd tot oplossing, en hoe lang het duurt staat als eerste in de kop. De kaart **Wat er gebeurde** opent de pagina — de beschrijving van het incident en de **Hoofdoorzaak**, die één **Bewerken** samen wijzigt — dan de kaart **OneUptime AI** — wat OneUptime AI vond, of waarom het niet begon — met de **Incidentfeed** eronder. Heeft een monitor het incident gemeld, dan noemt **Evaluatiedetails** onder de hoofdoorzaak de filters die overeenkwamen en wat elk vond, en **Details tonen** voegt een fragment van het antwoord en de controle zelf toe. Zie [Wat een incident of waarschuwing van de controle bewaart](/docs/monitor/criteria-and-statuses#wat-een-incident-of-waarschuwing-van-de-controle-bewaart). Heeft een metriekmonitor het incident gemeld, dan toont de telemetriekaart de metrieken die de monitor bewaakte rond het begin van het incident, met de waarde waarmee de monitor ze vergeleek als lijn, de eigen momenten van het incident op de grafieken gemarkeerd en gearceerd wat de monitor evalueerde: kies een ander tijdsbereik (het uur of de dag voordat het begon, van het begin tot nu, wat de monitor zag, of een eigen bereik), sleep over een grafiek om in te zoomen, of wijzig een metriek, filter die of voeg er een toe, allemaal zonder het incident te verlaten. De tabbladen voor logboeken, traces en uitzonderingen volgen hetzelfde bereik, en het adres van de pagina bewaart wat je wijzigde, zodat een link ernaar dezelfde grafieken opent. Heeft een logboek-, trace- of uitzonderingsmonitor het gemeld, dan toont de kaart wat de query van de monitor vond in het venster dat hij evalueerde, met de andere signalen op tabbladen ernaast: kies een ander bereik rond het incident, of een eigen bereik, en elk tabblad volgt; sleep over de volumegrafiek om in te zoomen, en **Opnieuw instellen** gaat terug naar wat de monitor zag. Ernaast staan de kaart **Getroffen resources**, met de monitorstatus die het incident instelt, de kaart **Video Call**, de kaart **Incidentdetails** (bereikbaarheidsbeleid, meldingen aan abonnees, de statuspagina's waartoe het beperkt is, labels, incidentnummer, en de ID van het incident op een kleine regel **ID** onderaan, één klik van je klembord), **Incidentrollen** en de aangepaste velden van het incident. Heeft je project [metingen](/docs/incidents/settings#metingen), dan zegt een kaart **Metingen** onder **Incidentdetails** wat elke meting voor dit incident aangeeft: **12 minuten**, **Loopt al 5 minuten**, **Niet bereikt**.
- **Statustijdlijn** — elke status waarin het incident heeft gestaan, getekend als tijdlijn: een band met elke status zo lang als die duurde, en daaronder elke wijziging met begin en einde, duur en de meldingsstatus voor abonnees. **Oorzaak bekijken** en **Logboeken bekijken** leggen uit waarom elke wijziging gebeurde, en **Tabel** toont dezelfde wijzigingen als tabel, met **Begint op**, **Eindigt op** en **Duur**.
- **SLA** — het bijhouden van de SLA voor dit incident.
- **Beschrijving**, **Hoofdoorzaak**, **Herstel** — drie Markdown-pagina's. De beschrijving is degene die op je statuspagina verschijnt. De pagina Hoofdoorzaak toont ook de metrieken achter het incident, zoals de telemetriekaart van het overzicht doet, zodat je ze over elk bereik rond het incident kunt lezen terwijl je opschrijft waarom het gebeurde. Heeft het incident geen momentopname van een metriekcontrole bewaard (een incident dat met de hand op een metriekmonitor is gemeld, bijvoorbeeld), dan toont de pagina de metrieken van die monitor zoals de monitor ze nu leest, en zegt dat.
- **Runbooks** — de runbook-uitvoeringen die aan dit incident hangen.
- **Postmortem** — het verslag en de bijlagen, die je eventueel op de statuspagina kunt publiceren. Je team schrijft het samen, op de pagina: iedereen die het open heeft, ziet elke wijziging terwijl die wordt getypt, en kan opmerkingen plaatsen bij de woorden ervan en de mensen vermelden die het nodig heeft. Er is geen knop om op te slaan, en **Versiegeschiedenis** bewaart de eerdere versies. **Generate with AI** schrijft er een concept van voor je, en **Sjabloon toepassen** — getoond zodra het project een postmortem-sjabloon heeft — laat het met een sjabloon beginnen. De bijlagen en de statuspagina staan op de kaart **Publicatie**, eronder: **Publicatie bewerken** vraagt om de **Postmortem-bijlagen**, en daarna om **Publiceren op statuspagina**; alleen zolang dat aanstaat, vraagt het om **Abonnees op de hoogte stellen** en **Postmortem gepubliceerd op**, dat op nu wordt gezet als je publiceren aanzet. Abonnees horen het één keer, wanneer het postmortem wordt gepubliceerd: de eerste keer dat de statuspagina het toont, waarvoor **Publiceren op statuspagina** aan moet staan en er een notitie geschreven moet zijn. Het opnieuw opslaan, of het bewerken terwijl het gepubliceerd is, werkt de statuspagina bij en laat niemand iets weten; het opnieuw publiceren nadat je het van de statuspagina hebt gehaald, laat het hun opnieuw weten. Een postmortem dat wordt gepubliceerd terwijl het incident verborgen is, wordt verstuurd zodra het incident zichtbaar wordt. Zie [Het postmortem](/docs/status-pages/subscribers#de-postmortem). De kaart **Postmortem** toont ook hoe ver het postmortem is, zoals **Niet gestart**, **Concept** of **Voltooid**, en van wie het is: zie [Postmortem-analyses](/docs/incidents/postmortems).
- **Gekoppelde waarschuwingen** — de waarschuwingen die aan dit incident gekoppeld zijn, met de huidige status van elke waarschuwing, en wie haar koppelde en wanneer. Waarschuwingen hebben een bijpassende pagina **Gekoppelde incidenten**. Zie [Gekoppelde waarschuwingen](/docs/incidents/linked-alerts).
- **Rollen**, **Bereikbaarheidsuitvoeringen**, **Eigenaren** — wie eraan werkt, welk beleid is uitgevoerd en wie meldingen krijgt.
- **Meldingslogboeken**, **AI-activiteit**, **Auditlogboeken** — wat er is verstuurd en wat er is veranderd.
- **Privénotities** en **Openbare notities** — wat je team en je klanten is verteld. Zie [Incidentnotities, eigenaren en feed](/docs/incidents/notes-owners-and-feed).
- **Aangepaste velden**, **Instellingen**, **Incident verwijderen** — de pagina **Instellingen** bevat **Zichtbaar op statuspagina** en **Privé-incident**, de kaart **Bereik van statuspagina's** die het incident tot enkele statuspagina's beperkt, en de kaart **Herinneringen**, waarvan de schakelaar **Herinneringen sturen** wordt opgeslagen zodra je hem omzet en laat zien wanneer de volgende herinnering uitgaat.

## Wie bericht kreeg

Het **Overzicht** van een incident heeft een kaart **Wie bericht kreeg**. Die laat zien wie OneUptime over het incident bericht heeft gestuurd, waarmee en wat mislukte, gelezen uit wat er gebeurde: de uitvoeringen van het bereikbaarheidsbeleid en elk Slack-, Microsoft Teams- of Mattermost-bericht, elke e-mail, sms, oproep, pushmelding, elk WhatsApp- of Telegram-bericht en elke webhook die erover is verstuurd.

- De eerste woorden tellen de personen en kanalen die bericht kregen, zeggen wie het incident heeft bevestigd en hoe lang na de eerste oproep, en hoeveel meldingen zijn mislukt.
- Elke persoon krijgt één regel: hoe de oproep diegene bereikte (het bereikbaarheidsbeleid, het niveau, het team of het rooster), waarmee, en waar diegene staat: **Bevestigd**, **Gemeld**, **Bezig met verzenden**, **Mislukt** of **Niet opgeroepen**. **Details tonen** zet elke oproep en elke melding op tijdsvolgorde, met waarom er een mislukte of waarom iemand niet is opgeroepen.
- Een team of rooster dat niemand bereikte, een beleid dat nog niet heeft opgeroepen (bijvoorbeeld een dat op werktijd wacht), de kanalen waarin is gepost en de abonnees van de statuspagina krijgen ook elk een regel. Een druk incident toont de eerste personen, de rest staat een klik verder.
- Zolang het incident open is, leest de kaart zich in de eerste vijf minuten van het incident om de paar seconden opnieuw in, daarna eens per minuut.
- Ze toont alleen wat u al kunt lezen: de kaart van een privé-incident is voor wie het incident kan openen, en meldingen of uitvoeringen van bereikbaarheidsbeleid die u niet kunt openen, worden onder de lijst geteld, nooit genoemd. De **Meldingslogboeken** bevatten elk bericht volledig.

## Hoe incidenten in de rest van OneUptime passen

- **Monitoren zien het probleem; incidenten leggen het vast.** Een criteriaregel van een monitor kan automatisch een incident melden en daarbij de titel, ernst, het bereikbaarheidsbeleid, de eigenaren, labels en herstelnotities vooraf invullen. Zie [Incident- en waarschuwingstemplates](/docs/monitor/incident-alert-templating) voor de variabelen die daar beschikbaar zijn.
- **Waarschuwingen zijn de signalen; incidenten zijn de respons.** Koppel de waarschuwingen die een incident verklaart eraan, vanaf beide kanten, en twee projectschakelaars, die in nieuwe projecten aanstaan, bevestigen en lossen die waarschuwingen samen met het incident op. Zie [Gekoppelde waarschuwingen](/docs/incidents/linked-alerts).
- **Bereikbaarheidsbeleid doet het oproepen.** Hang beleid aan in de stap **Bereikbaarheid en rollen** van de meldwizard, aan een sjabloon, of via **Incidenten → Regels → Bereikbaarheidsregels**. Elke overeenkomende regel gaat af — wat wordt uitgevoerd, is de vereniging van alle overeenkomsten plus alles wat er rechtstreeks aan hangt, zonder dubbelingen.
- **Runbooks vertellen mensen wat ze moeten doen.** Runbook-regels hangen automatisch een procedure aan wanneer een overeenkomend incident wordt aangemaakt, en responders kunnen er met de hand een starten vanuit het incident. Zie [Runbooks – Overzicht](/docs/runbooks/index).
- **Statuspagina's informeren klanten.** Een incident verschijnt in de actieve lijst van een statuspagina wanneer de pagina een van zijn monitoren toont, de pagina incidenten heeft ingeschakeld, het incident als zichtbaar op de statuspagina is gemarkeerd en de huidige status boven de opgeloste status staat. Een incident dat tot enkele statuspagina's is beperkt, verschijnt alleen daar. Privé-incidenten zijn altijd verborgen voor elke statuspagina. Zie [Statuspagina's – Overzicht](/docs/status-pages/index) en [Eén statuspagina per doelgroep](/docs/status-pages/one-status-page-per-audience).
- **Workflows automatiseren eromheen.** Met de triggers **Bij aanmaken: Incident**, **Bij bijwerken: Incident**, **Bij aanmaken of bijwerken: Incident** en **Bij verwijderen: Incident** bouw je automatisering zonder code bovenop de levenscyclus van het incident. Zie [Workflows – Overzicht](/docs/workflows/index).

## Volgende stappen

:::cards
- [Een incident melden](/docs/incidents/declaring-incidents): Loop de wizard veld voor veld door, of meld vanuit een sjabloon, een monitor of de API.
- [Incidentstatussen en ernstniveaus](/docs/incidents/states-and-severities): Voeg eigen statussen toe en zie precies wat elke status doet.
- [Statuspagina's – Overzicht](/docs/status-pages/index): Hoe incidenten je klanten bereiken.
- [Abonnees en aankondigingen](/docs/status-pages/subscribers): Wie een melding krijgt als een incident verandert.
:::
