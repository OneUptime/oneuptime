# Incidentnotities, eigenaren en feed

Elk incident verzamelt een geschreven verslag terwijl je eraan werkt: updates voor je klanten, werknotities voor je team, en een activiteitenfeed van alles wat er gebeurde. Deze pagina behandelt het schrijven van openbare en privénotities, wie elke notitie bereikt, de incidentfeed, en de eigenaren die over elke wijziging bericht krijgen.

:::cards
- [Een openbare notitie plaatsen](#een-openbare-notitie-plaatsen): Vertel klanten wat je weet, op de statuspagina en met een melding.
- [Wanneer abonnees een melding krijgen](#wanneer-een-openbare-notitie-abonnees-echt-bereikt): De controles waar een openbare notitie doorheen gaat, en haar badge.
- [De incidentfeed](#de-incidentfeed): De tijdlijn van alles wat er gebeurde.
- [Eigenaren](#eigenaren): Wie verantwoordelijk is, en wat ze te horen krijgen.
:::

## Hoe het werkt

Een deel van wat je schrijft, is voor je klanten — de update die om 02:14 op de statuspagina verschijnt met de mededeling dat je de foute deploy hebt gevonden. De rest is voor je team — de stacktrace die iemand plakte, de grafiek die eindelijk klopte, het besluit om over te schakelen. OneUptime houdt die twee doelgroepen uit elkaar, en legt allebei vast op het incident.

```mermaid title="Wie leest wat je op een incident schrijft"
flowchart TB
    subgraph write["Wat je schrijft"]
        direction LR
        public["Openbare<br/>notitie"]
        private["Privénotitie"]
    end
    public --> page["Statuspagina<br/>en abonnees"]
    public --> owners["Eigenaren<br/>van het<br/>incident"]
    private --> owners
    public --> feed["Incidentfeed"]
    private --> feed
```

**Openbare notities** worden op je statuspagina gepubliceerd en kunnen abonnees een melding sturen. **Privénotities** (het model `IncidentInternalNote`) blijven binnen het dashboard. Daaronder liggen de **Incidentfeed**, een tijdlijn waaraan alleen wordt toegevoegd en die alles vastlegt wat er met het incident gebeurde, en de lijst **Eigenaren**, die bepaalt wie bericht krijgt.

Alles hangt aan het zijmenu van het incident: **Notities → Openbare notities**, **Notities → Privénotities** en **Team → Eigenaren**. De feed staat op de pagina **Overzicht** van het incident.

## Openbare notities tegenover privénotities

De twee soorten notities lijken in het dashboard op elkaar en gedragen zich heel verschillend.

|                          | Openbare notitie                                                    | Privénotitie                                                    |
| ------------------------ | ------------------------------------------------------------------- | --------------------------------------------------------------- |
| Model                    | `IncidentPublicNote`                                                | `IncidentInternalNote`                                          |
| Getoond op statuspagina's | Ja, als deel van de tijdlijn van het incident                      | Nooit — niets in de statuspagina-app leest ze                   |
| Plaatsingstijd           | `postedAt`, die je zelf kunt instellen                              | Geen: gestempeld en gesorteerd op `createdAt`                   |
| Meldt abonnees           | Als **Abonnees van de statuspagina een melding sturen** aanstaat                     | Nooit: ze heeft helemaal geen velden voor abonnees              |
| Bijlagen bereikbaar voor | Bezoekers van de statuspagina, via een route van de statuspagina    | Alleen de geauthenticeerde dashboard-API                        |
| Meldt eigenaren          | Ja                                                                  | Ja                                                              |

**Wat "privé" werkelijk betekent.** Het betekent "niet gepubliceerd op de statuspagina" — niet "beperkt tot een kleinere groep mensen". De ingebouwde rollen die een incident kunnen lezen, lezen beide soorten notities, dus wie het incident kan lezen, kan meestal ook de privénotities lezen; in een aangepaste rol zijn het aparte machtigingen, **Read Incident Status Page Note** en **Read Incident Internal Note**. Moet je beperken wie een incident überhaupt kan zien, gebruik dan de vlag **Privé-incident** (`isPrivate`) op het incident zelf, die het incident voor elke statuspagina verbergt en het beperkt tot de gebruikers die eigenaar zijn, de leden van de teams die eigenaar zijn, en Projectbeheerders en Projecteigenaren. Een privé-incident krijgt helemaal geen openbare notities: zie [Privé-incidenten krijgen alleen privénotities](#privé-incidenten-krijgen-alleen-privénotities).

**Eigenaren zien beide.** De taak die eigenaren meldingen stuurt, vraagt openbare en privénotities samen op. Een privénotitie is privé voor je abonnees, niet voor de mensen die reageren.

| Als je wilt…                                           | Kies             |
| ------------------------------------------------------ | ---------------- |
| Klanten vertellen wat je weet en wanneer je meer weet  | **Openbare notitie** |
| Een update terugdateren die je al ergens anders stuurde | **Openbare notitie** |
| Een hypothese, een uitgevoerd commando of een doodlopend spoor vastleggen | **Privénotitie** |
| Een heap dump of een schermafbeelding van een intern dashboard bijvoegen | **Privénotitie** |

## Een openbare notitie plaatsen

:::steps
### Open de openbare notities

Open het incident en kies **Notities → Openbare notities** in het zijmenu. De editor boven de notities zegt wie de notitie gaat lezen voordat je haar plaatst: **Public · Visible on your status page**, of **Public · No status page shows this incident yet** zolang geen statuspagina het incident toont.

### Schrijf de update

Schrijf de notitie in Markdown, of begin vanuit een van je **Sjablonen** of vanuit **Concept met AI**. Voeg met **Bijvoegen** bestanden toe als abonnees ze moeten zien.

### Bepaal wie bericht krijgt

Laat **Abonnees van de statuspagina een melding sturen** aangevinkt om abonnees een melding te sturen, of vink het uit om stil te publiceren. **Wordt geïnformeerd** eronder toont welke statuspagina's de notitie bereikt, en **Voorbeeld** toont de e-mail die ze krijgen.

### Plaats haar

Klik op **Update plaatsen**, of druk op Ctrl+Enter (⌘+Enter op een Mac). De notitie verschijnt bovenaan de lijst, met een badge die haar melding volgt.
:::

Dezelfde editor opent boven aan de incidentfeed, op de pagina **Overzicht** van het incident (zie [De incidentfeed](#de-incidentfeed)), dus een notitie wordt vanaf beide plekken op dezelfde manier geschreven.

| Bedieningselement                  | Doel                                                                                                                                          |
| ---------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------- |
| De notitie                         | De tekst, in Markdown. Verplicht.                                                                                                             |
| **Sjablonen**                      | Zet een van je notitiesjablonen in de notitie, na wat je al hebt getypt. Zie [Notitiesjablonen](#notitiesjablonen).                             |
| **Concept met AI**                  | Schrijft vanuit het incident een concept van de notitie, dat je zelf bewerkt. Zie [Een notitie met AI genereren](#een-notitie-met-ai-genereren). |
| **Bijvoegen**                         | Bestanden die met abonnees op de statuspagina worden gedeeld. Optioneel.                                                                      |
| **Nu geplaatst**                     | Wanneer de notitie zegt geplaatst te zijn: het moment dat je haar plaatst, tenzij je hier een eerder tijdstip kiest, in je huidige tijdzone.   |
| **Abonnees van de statuspagina een melding sturen** | Selectievakje. Standaard aan, tenzij het incident werd gemeld zonder abonnees op de hoogte te stellen — dan begint het uit. Zet het uit om stil te publiceren. |

**Een notitie waaraan je begint, blijft bewaard tot je haar plaatst.** Terwijl je schrijft, meldt de editor **Concept opgeslagen**: je browser bewaart de tekst van de notitie, haar tijdstip en je keuze over abonnees, apart voor elk incident en elk soort notitie. **Sluiten** klapt de editor in zonder iets te vragen, en je kunt de pagina verlaten of het tabblad sluiten en verdergaan waar je was, vanuit de feed of vanaf de notitiepagina. Het concept verdwijnt wanneer je het plaatst, wanneer je **Concept verwerpen** kiest, wanneer je uitlogt, en vanzelf zeven dagen na je laatste wijziging. Bestanden die je met **Bijvoegen** toevoegt, worden niet bewaard: voeg ze na het herladen opnieuw toe.

**Stille incidenten blijven stil.** Werd een incident gemeld met **Statuspagina-abonnees op de hoogte stellen** uit (of als privé-incident), dan hebben de abonnees er nooit iets over gehoord, dus een openbare notitie hoort niet het eerste te zijn wat ze horen. Op zo'n incident begint het selectievakje uit, met een regel eronder die uitlegt waarom. Je kunt het nog steeds aanvinken om abonnees over die notitie te informeren. Notities die zonder expliciete keuze worden geplaatst, volgen dezelfde regel: notities uit Slack en Microsoft Teams, workflows, en API-verzoeken die `shouldStatusPageSubscribersBeNotifiedOnNoteCreated` weglaten. Een expliciete `true` of `false` blijft altijd behouden. Openbare notities op [onderhoudsgebeurtenissen](/docs/status-pages/subscribers#onderhoudsgebeurtenissen) en [incidentepisodes](/docs/status-pages/subscribers#incidentepisoden) volgen een vergelijkbare regel, gebaseerd op of het evenement of de episode zelf bij het aanmaken abonnees een melding stuurde. Een privé-incident of privé-episode krijgt helemaal geen openbare notities.

**Zie wie de notitie bereikt.** Zolang **Abonnees van de statuspagina een melding sturen** aangevinkt is, noemt een regel **Wordt geïnformeerd** eronder de statuspagina's waar de notitie naartoe gaat, met per kanaal een aantal abonnees "tot", en de pagina's die de monitoren van het incident tonen maar geen bericht krijgen, met de reden. Krijgt niemand bericht, dan toont hij niets, tenzij het bereik van statuspagina's van het incident de reden is; waarom niemand bericht krijgt (het incident is verborgen, geen statuspagina toont het, of de pagina's die het tonen sturen niets), zegt de regel onder het selectievakje. Hij volgt het bereik van statuspagina's van het incident, dus een notitie op een incident dat tot twee locatiepagina's is beperkt, zegt dat ze die twee bereikt. Zie [Eén statuspagina per doelgroep](/docs/status-pages/one-status-page-per-audience).

**Zie wat ze krijgen.** Naast hetzelfde selectievakje toont **Voorbeeld** de e-mail die de abonnees van elk van die statuspagina's krijgen voor de notitie die je schrijft, en welk sjabloon die gebruikt en waarom. Het blijft grijs tot de notitie wat tekst heeft. **Test naar mij sturen** stuurt die e-mail naar het e-mailadres van je eigen account, en naar niemand anders. Zie [Abonnees en aankondigingen](/docs/status-pages/subscribers#een-voorbeeld-van-de-e-mail-bekijken-voordat-die-wordt-verzonden).

> [!TIP]
> **De plaatsingstijd is het echte tijdstempel van de notitie.** Statuspagina's sorteren en tonen openbare notities op `postedAt`, niet op wanneer je ze typte — dus als je de statuspagina bijwerkt met een update die je 40 minuten geleden verstuurde, kies dan **Nu geplaatst** en stel in wanneer het echt gebeurde. Komt een notitie via de API (`/api/incident-public-note`) zonder tijdstip binnen, dan stempelt OneUptime de huidige tijd.

Elke notitie toont wie haar schreef, haar plaatsingstijd, de weergegeven Markdown met haar bijlagen en, in haar kop, hoe het met haar melding aan abonnees staat. **Notities doorzoeken…** vindt notities op wat ze zeggen, en de feed kan met de nieuwste of de oudste eerst worden gelezen. Links naar andere sites en naar bijlagen openen in een nieuw tabblad. Regels die met `>` beginnen, worden als citaat getoond; begin het met een eigen regel, `> [!NOTE]`, `> [!TIP]` of `> [!WARNING]`, om het in plaats daarvan als opvallend kader te tonen.

## Een privénotitie plaatsen

**Notities → Privénotities** is bewust eenvoudiger. Het is dezelfde editor, met **Privé · Alleen wie dit incident kan zien, kan dit lezen**, met de notitie, **Sjablonen**, **Concept met AI** en **Bijvoegen** voor bestanden, die alleen kunnen worden geopend door wie de notitie kan lezen. De regel **Schrijf een privénotitie…** boven aan de incidentfeed opent hem daar. Via de API zijn privénotities `/api/incident-internal-note`.

Geen plaatsingstijd, geen selectievakje voor abonnees — de notitie wordt gestempeld wanneer ze wordt aangemaakt.

Beide soorten notities worden geschreven in de Markdown-editor, die lijstitems nest met **Inspringing vergroten** en **Inspringing verkleinen** — of Tab en Shift+Tab — en de lijsten, links en opmaak behoudt van wat je plakt uit Word, Google Docs of een andere OneUptime-pagina. Ctrl+Z maakt een inspringing ongedaan, en in de visuele modus ook de blokken en plakbewerkingen die de editor invoegde, in volgorde met wat je typte. Een codeblok dat je uit een notitie kopieert, wordt weer geplakt als codeblok, en een woord dat je eruit kopieert als inline code. Zie [Een incident melden](/docs/incidents/declaring-incidents#stap-1-incidentdetails).

## Privé-incidenten krijgen alleen privénotities

Een privé-incident staat op geen enkele statuspagina en stuurt geen enkele abonnee een melding (zie [Een incident van de statuspagina houden](/docs/incidents/states-and-severities#een-incident-van-de-statuspagina-houden)), dus een openbare notitie erbij zou niemand bereiken voor wie ze geschreven is. OneUptime biedt er geen aan:

- **De pagina met openbare notities** zegt "Dit incident is privé, dus er kunnen geen openbare notities aan worden toegevoegd. Gebruik een privénotitie." waar het invoerveld stond, met een knop **Privénotitie toevoegen** die de privénotities opent. In de editor boven aan de feed is **Openbaar** vergrendeld en zegt hetzelfde.
- **Bij het wijzigen van de status** vouwt het dialoogvenster een privénotitie onder **Privénotitie toevoegen** in plaats van de openbare, en vraagt niets over abonnees. De bulkactie **Status wijzigen** voegt haar notitie als privénotitie toe aan elk privé-incident dat ze verplaatst, en stuurt niemand een melding over die incidenten.
- **In Slack en Microsoft Teams** slaat een 📣 of 📢 op een bericht in het kanaal het bericht op als privénotitie, en de bevestiging zegt waarom.
- **Via de API, workflows en OneUptime AI** wordt een openbare notitie erbij geweigerd met dezelfde zin, en een statuswijziging die met zo'n notitie wordt verstuurd, wordt in zijn geheel geweigerd, dus de status verandert niet. De herinneringen voor openbare notities van een SLA-regel wachten tot het weer openbaar is; de privéherinneringen worden gewoon geplaatst.

Openbare notities die zijn geplaatst voordat het incident privé werd, blijven. Je kunt ze nog steeds lezen, bewerken en verwijderen, maar niets biedt aan abonnees erover te informeren. Maak het incident weer openbaar en zet **Zichtbaar op statuspagina** aan, dan verschijnen ze weer op de statuspagina's en kunnen er nieuwe openbare notities worden toegevoegd. Incidentepisodes werken op dezelfde manier.

## Bijlagen bij notities

Beide soorten notities accepteren bestandsbijlagen via de knop **Bijvoegen** van de editor, en beide tonen onder de tekst van de notitie een lijst bijlagen met per bestand een link **Download attachment**.

Waar ze uiteenlopen, is wie het bestand kan ophalen:

- **Bijlagen van openbare notities** zijn te downloaden door bezoekers van de statuspagina via een route van de statuspagina, samen met de notitie zelf.
- **Bijlagen van privénotities** zijn alleen bereikbaar via de geauthenticeerde dashboard-API. Er is geen route van de statuspagina voor.

Daardoor zijn bijlagen dezelfde keuze tussen openbaar en privé als de tekst van de notitie. Een afbeelding voor de tijdlijn die klanten zien, hoort bij een openbare notitie; een configuratiedump bij een privénotitie.

Afbeeldingen volgen dezelfde keuze. Een afbeelding die je in een notitie plakt of sleept, of toevoegt met **Afbeelding uploaden**, wordt opgeslagen in het project van het incident en in de notitie getoond, en wie haar kan zien, volgt de notitie:

- **In een privénotitie** — of in een openbare notitie voordat die is geplaatst — wordt een afbeelding alleen getoond aan de leden van het project die de notitie mogen lezen, of een ander record dat de afbeelding toont, aangemeld zoals het project vereist, en aan wie haar heeft toegevoegd. Een lid wiens rol alleen monitoren leest, ziet haar niet, zelfs niet met het adres ervan. Iedereen anders die het adres ervan opent, ziet niets, alsof er geen afbeelding was.
- **In een openbare notitie** wordt een afbeelding getoond aan iedereen die de notitie kan zien: op de statuspagina, en in de e-mails die de abonnees krijgen. Een openbare notitie wordt getoond met haar incident, nooit zonder: zolang het incident verborgen is voor statuspagina's of privé is, worden de afbeeldingen van de notities ook alleen getoond aan de leden van het project die ze mogen lezen.

Elke upload begint privé, vanuit het dashboard en vanuit de API. Een afbeelding is alleen voor iedereen te zien zolang iets wat je statuspagina's tonen haar bevat: een openbare notitie zolang haar incident, episode of onderhoudsgebeurtenis op statuspagina's wordt getoond, een aankondiging vanaf het moment dat ze wordt getoond, de beschrijving van het incident zolang het incident **Zichtbaar op statuspagina** is en niet privé, zijn postmortem zodra dat daar ook is gepubliceerd, de beschrijving van een episode of van een onderhoudsgebeurtenis zolang die op statuspagina's wordt getoond (nooit zolang de episode privé is), en de eigen beschrijvingen van het overzicht, de groepen en de middelen van de statuspagina. Houdt dat op — het incident wordt verborgen of privé gemaakt, de afbeelding wordt eruit gehaald, de notitie of het incident wordt verwijderd — dan is de afbeelding weer privé, tenzij iets anders wat je statuspagina's tonen haar nog bevat. De beschrijving en het bedankbericht van een formulier tonen hun afbeeldingen op dezelfde manier aan iedereen, zolang het formulier inzendingen accepteert.

Een privéafbeelding volgt wat het lid mag lezen, waar ze ook wordt getoond: in een notitie, een beschrijving, een sjabloon, een aangepast veld of de incidentinstellingen van een monitor ziet een lid haar wanneer het een van de records mag lezen die haar tonen. Een afbeelding die geen enkel record meer toont — uit de tekst gehaald, of haar notitie of incident verwijderd — wordt alleen getoond aan wie haar heeft toegevoegd, dus een afbeelding eruit halen is hoe u haar terugneemt. Wie een afbeelding heeft toegevoegd, ziet haar altijd, zodat ze zichtbaar blijft tijdens het schrijven, voordat de notitie is opgeslagen.

Een notitie lezen via de API, Terraform of een workflow toont alleen de bijlagen die de lezer mag openen: bestanden van het project van de notitie, en openbare bestanden. Een bijlage die een notitie uit een ander project noemt, wordt uit de lijst weggelaten, alsof de notitie haar niet had.

## Een notitie met AI genereren

De editor heeft een knop **Concept met AI**, op beide notitiepagina's en boven aan de feed. Hij stuurt het incident naar de [LLM-provider](/docs/ai/llm-provider) van je project en zet de gegenereerde Markdown in de notitie, waar je die bewerkt voordat je plaatst — er wordt niets automatisch gepubliceerd.

| Dialoogvenster                     | Wat het schrijft                                                     | Sjablonen                                                         |
| ---------------------------------- | -------------------------------------------------------------------- | ----------------------------------------------------------------- |
| **Openbare notitie maken met AI**   | Een notitie voor klanten, op basis van een analyse van de incidentgegevens. | **Status Update**, **Resolution Notice**, **Maintenance Update** |
| **Privénotitie maken met AI**  | Een interne technische notitie.                                      | **Investigation Update**, **Technical Analysis**, **Shift Handoff** |

Achter de knop stuurt het dashboard een verzoek naar `/incident/generate-note-from-ai/{incidentId}` met het gekozen sjabloon en een notitietype `public` of `internal`.

Wat er wordt verstuurd, is de tekst van het incident. Een afbeelding of een bestand dat erin is ingesloten — een schermafbeelding die in de beschrijving is geplakt bijvoorbeeld — wordt vervangen door een korte aanduiding zoals `[image omitted: PNG, 340 KB]`, en elk tekstveld wordt ingekort tot 16.000 tekens, zodat één grote plakbewerking de rest nooit verdringt. Het incident zelf houdt zijn afbeeldingen.

## Notitiesjablonen

Schrijft je team bij elke storing dezelfde drie updates, sla ze dan één keer op. Het menu **Sjablonen** van de editor toont ze, op beide notitiepagina's en boven aan de feed, en er een kiezen zet het in de notitie.

Sjablonen worden gedeeld tussen openbare en privénotities: één sjablonenlijst dient voor beide, en hetzelfde sjabloon kan in beide soorten notities worden ingevoegd.

Plaatshouders in een sjabloon — `{{incident.title}}`, `{{incident.state}}`, `{{incident.customFields.impact}}` en de andere die onder [Notitiesjablonen](/docs/incidents/settings#notitiesjablonen) staan — worden ingevuld met de huidige waarden van het incident als je het kiest, op de notitiepagina's en in de dialoogvensters **Bevestigen** en **Oplossen**. Wat je al had getypt, wordt nooit gewijzigd, en een plaatshouder zonder waarde blijft zoals hij is geschreven.

> [!IMPORTANT]
> Lees de ingevulde notitie voordat je een openbare plaatst: `{{incident.affectedStatusPages}}` noemt elke statuspagina die het incident bereikt, en de abonnees van al die pagina's lezen het.

Je beheert ze onder **Incidenten → Instellingen → Sjablonen en notities → Notitie-sjablonen** — de kaart heet **Openbare of privénotitiesjablonen voor incidenten** en het formulier is één pagina: **Sjabloonnaam** en **Sjabloonbeschrijving**, allebei verplicht, en dan de tekst. Zolang je er nog geen hebt, zegt het menu **Sjablonen** dat en linkt het daarnaartoe.

## Notities plaatsen vanuit Slack of Microsoft Teams

Heb je een werkruimte gekoppeld, dan hoeven responders het kanaal nooit te verlaten. Zowel Slack als Microsoft Teams biedt een actie om een notitie toe te voegen die een dialoogvenster opent met een vervolgkeuzelijst **Note Type** — **Public Note** (geplaatst op de statuspagina) of **Private Note** (alleen wie het incident kan zien, kan deze lezen) — en een tekstvak **Note**, en die het resultaat rechtstreeks op het incident schrijft. Bij een privé-incident vraagt het niet om een **Note Type** en voegt het een privénotitie toe: zie [Privé-incidenten krijgen alleen privénotities](#privé-incidenten-krijgen-alleen-privénotities).

Drie details die het weten waard zijn:

- **Bescherming tegen dubbelingen** — elke notitie legt vast uit welk Slack-bericht ze kwam (`postedFromSlackMessageId`, in de vorm `channel_id:message_ts`), dus als meerdere mensen op hetzelfde bericht reageren, levert dat één notitie op, geen vijf.
- **Notities komen terug** — beide soorten notities plaatsen zet ook een bericht in het gekoppelde incidentkanaal, omdat het feeditem van de notitie wordt aangemaakt met meldingen naar de werkruimte aan. Een openbare notitie die op goedkeuring wacht, wordt daar geplaatst zodra ze is gepubliceerd: zie [Goedkeuring van openbare notities](#goedkeuring-van-openbare-notities).
- **Geplaatst als de persoon die het vroeg** — een notitie uit het dialoogvenster of uit een reactie wordt geplaatst met de OneUptime-machtigingen van die persoon, dus daarvoor is diens machtiging nodig om dat soort notitie op het incident te plaatsen. Wordt die geweigerd, dan krijgt diegene te horen waarom — in een direct bericht in Slack, en in het gesprek in Microsoft Teams (in de thread van het bericht, bij een reactie) — en er wordt niets geplaatst.

## Wanneer een openbare notitie abonnees echt bereikt

Een openbare notitie aanmaken met **Statuspagina-abonnees op de hoogte stellen** aan garandeert op zichzelf niet dat er een e-mail uitgaat. De notitie moet door een reeks controles komen, en elke mislukking legt een specifieke reden vast in plaats van een fout te geven:

```mermaid title="De controles waar een openbare notitie doorheen gaat voordat abonnees ervan horen"
flowchart TB
    note["Openbare notitie geplaatst"] --> box{"Meldingsvakje aan?"}
    box -->|Nee| skipped["Abonnees niet op de hoogte gesteld"]
    box -->|Ja| incident{"Incident op statuspagina's?"}
    incident -->|Nee| skipped
    incident -->|Ja| pages{"Pagina binnen het bereik?"}
    pages -->|Nee| skipped
    pages -->|Ja| prefs{"Abonnee aangemeld?"}
    prefs -->|Ja| sent["Bericht verstuurd"]
```

1. **Statuspagina-abonnees op de hoogte stellen** moet aanstaan. Staat het uit, dan wordt de notitie als overgeslagen gestempeld op het moment dat ze wordt aangemaakt. Het begint uit op incidenten die werden gemeld zonder abonnees op de hoogte te stellen.
2. De notitie moet horen bij een incident dat nog bestaat.
3. Aan het incident moet minstens één monitor hangen — zonder monitoren is er geen middel op een statuspagina om de notitie naartoe te leiden.
4. De vlag **Zichtbaar op statuspagina** (`isVisibleOnStatusPage`) van het incident moet waar zijn, en het incident mag niet privé zijn (`isPrivate`). Een privé-incident is verborgen voor elke statuspagina, wat de vlag ook zegt — zie [Een incident van de statuspagina houden](/docs/incidents/states-and-severities#een-incident-van-de-statuspagina-houden).
5. Elke statuspagina die het incident bereikt, moet **Incidenten weergeven** (`showIncidentsOnStatusPage`) aan hebben staan. De pagina's die het bereikt, zijn die welke zijn monitoren tonen, ingeperkt tot de pagina's waartoe het incident is beperkt, als die er zijn. Een incident dat tot geen enkele pagina is beperkt, slaat de pagina's over die alleen incidenten tonen die tot hen beperkt zijn. Zie [Eén statuspagina per doelgroep](/docs/status-pages/one-status-page-per-audience).
6. Elke abonnee moet door zijn eigen voorkeuren komen — niet afgemeld, en geabonneerd op dit middel en op het gebeurtenistype `Incident` waar de pagina abonnees laat kiezen.

> [!NOTE]
> **Meldingen zijn niet direct.** De taak die ze verstuurt, draait één keer per minuut, dus reken op maximaal ongeveer een minuut tussen het opslaan van de notitie en het vertrek van de e-mail. Dat is wat **Abonnees krijgen binnenkort een melding** op een notitie betekent, en **Sending Soon** bij de eigen meldingen van het incident.

De kop van een openbare notitie volgt de hele reis met een badge. Klik erop voor het statusbericht van de melding, dat zegt wat er gebeurde:

| Badge                          | Wat het betekent                                                                                                                                  |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Abonnees geen melding gestuurd**   | Er is niets verstuurd: de notitie werd geplaatst met **Statuspagina-abonnees op de hoogte stellen** uitgevinkt, of een van de poorten hierboven ging dicht. De reden is vastgelegd. |
| **Abonnees krijgen binnenkort een melding** | In de wachtrij, wachtend op de volgende run van de verzendtaak.                                                                                   |
| **Abonnees krijgen een melding**      | De taak werkt de lijst met abonnees af.                                                                                                           |
| **Abonnees een melding gestuurd**       | Het bericht van elke abonnee is verstuurd. Het statusbericht noemt per statuspagina hoeveel er via elk kanaal zijn gegaan.                        |
| **Melding mislukt**        | Niet elke abonnee heeft het bericht gekregen, of de taak stopte met een fout. Het statusbericht zegt welke.                                         |

**Verstuurd betekent verstuurd.** De taak wacht op elk bericht: een e-mail of sms telt als verstuurd zodra de mailserver of de sms-provider hem heeft aangenomen, en een bericht naar Slack, Microsoft Teams of een webhook zodra de andere kant heeft geantwoord. Een bericht dat wordt geweigerd, een fout geeft of binnen 4 minuten geen antwoord krijgt, telt als mislukt, en één mislukking zet de badge op **Melding mislukt**; de andere abonnees krijgen het bericht nog steeds. Het statusbericht luidt dan bijvoorbeeld `Not every subscriber was sent this notification: 2 of 61 messages failed. Site 03: 41 email sent. Site 07: 16 email, 2 SMS sent; 2 email failed.` "Verstuurd" is zo ver als OneUptime kan kijken: een mailserver kan een e-mail later nog terugsturen.

:::details Grote pagina's en lange verzendingen
De abonnees van een statuspagina worden afgewerkt tot iedereen is bereikt, en er zijn 20 berichten tegelijk onderweg. De badge blijft tot dan **Abonnees krijgen een melding**, en een klik erop zegt hoeveel berichten er tot nu toe zijn verstuurd. Een verzending waarvan de server halverwege herstart of niet meer reageert, gaat vanzelf verder met de abonnees die haar nog niet hebben gekregen. Zie [Abonnees en aankondigingen](/docs/status-pages/subscribers#controleren-wat-er-is-verzonden).
:::

### De melding van een notitie opnieuw versturen

Klik op de meldingsbadge van een notitie om te zien wat er gebeurde. Een notitie waarvan de melding mislukte, biedt **Melding opnieuw proberen** aan, en een notitie waarvan de melding is uitgegaan, biedt **Melding opnieuw verzenden** aan. Beide vragen het eerst: de bevestiging noemt de statuspagina's die de notitie nu zou bereiken, met per kanaal een aantal "tot", of zegt dat ze niemand zou bereiken, en zegt wat er gebeurt. Beide zetten de notitie terug in de wachtende staat, zodat de volgende run haar oppakt. **Melding opnieuw verzenden** verstuurt haar naar elke statuspagina die het incident nu bereikt, ook naar de abonnees die haar al kregen. **Melding opnieuw proberen** verstuurt haar alleen naar de abonnees die haar nog niet hebben gekregen, tenzij je **Opnieuw naar alle abonnees verzenden, ook naar wie haar al heeft ontvangen** aanvinkt. Heb je de pagina's waartoe het incident is beperkt sinds het plaatsen van de notitie gewijzigd, dan gaat ze naar de pagina's waartoe het nu is beperkt. Een notitie die werd geplaatst met **Statuspagina-abonnees op de hoogte stellen** uitgevinkt, biedt geen van beide aan, omdat het nooit de bedoeling was dat ze werd verstuurd, en geen van beide wordt aangeboden zolang een melding nog in de wachtrij staat of wordt verstuurd. Openbare notities op onderhoudsgebeurtenissen en incidentepisodes houden **Melding opnieuw proberen** alleen na een mislukking.

De melding van een notitie opnieuw versturen vertelt elke abonnee wat de notitie zegt, net als het plaatsen deed, dus daarvoor is de machtiging nodig om openbare notities te plaatsen die abonnees een melding sturen, en ook de machtiging om openbare notities te bewerken. Via de API is het dezelfde update die het dashboard doet, die `subscriberNotificationStatusOnNoteCreated` terugzet op `Pending`; ze wordt geweigerd voor een aanroeper zonder die machtigingen, voor een notitie die werd geplaatst zonder abonnees op de hoogte te stellen, en zolang de melding van de notitie wordt verstuurd.

:::details Hoe de melding 'aangemaakt' van het incident verdergaat
De melding 'aangemaakt' van het incident houdt ook bij naar welke statuspagina's ze volledig is verstuurd, en **Opnieuw proberen** op het **Overzicht** van het incident slaat die over. Op de andere pagina's gaat ze verder met de abonnees die haar nog niet hebben gekregen. De bevestiging van **Opnieuw proberen** biedt **Opnieuw naar elke statuspagina verzenden, ook naar de al bereikte pagina's** aan, wat er **Opnieuw naar alle pagina's verzenden** van maakt, en **Opnieuw verzenden** na een succes stuurt haar opnieuw naar elke pagina. Zie [Eén statuspagina per doelgroep](/docs/status-pages/one-status-page-per-audience#statuspaginas-toevoegen).
:::

### Een openbare notitie bewerken

**Een openbare notitie bewerken gebeurt stil, tenzij je erom vraagt.** Het bewerkingsformulier van de notitie heeft een selectievakje **Abonnees op de hoogte stellen van deze update**, elke keer uitgevinkt. Vink het aan voor een wijziging die abonnees moeten weten, en ze krijgen de bewerkte notitie, gemarkeerd als update; de notitie toont dan een tweede badge voor de update naast de oorspronkelijke, met een eigen **Melding opnieuw proberen** na een mislukking:

| Badge van de update         | Wat het betekent                                    |
| --------------------------- | --------------------------------------------------- |
| **Update in de wachtrij**   | Wacht op de volgende run van de verzendtaak.        |
| **Update wordt verzonden**  | De taak werkt de lijst met abonnees af.             |
| **Update verzonden**        | Elke abonnee heeft de bewerkte notitie gekregen.    |
| **Update mislukt**          | Niet elke abonnee heeft haar gekregen.              |
| **Update niet verzonden**   | Een van de poorten hierboven hield haar tegen.      |

Een verstuurde update wordt niet opnieuw aangeboden: bewerk de notitie met het vakje aangevinkt om de nieuwste tekst te versturen, of verstuur de notitie zelf opnieuw. Is de oorspronkelijke melding nog niet verstuurd, dan gaat er geen aparte update uit — de oorspronkelijke melding neemt de bewerking mee. Wordt ze op dat moment verstuurd, dan wacht de update tot ze klaar is en gaat daarna uit. Het selectievakje en het **Melding opnieuw proberen** van de update vragen dezelfde machtigingen als de melding van de notitie opnieuw versturen; zonder die machtigingen kun je de notitie nog steeds bewerken, zonder iemand iets te laten weten. Zie [Abonnees en aankondigingen](/docs/status-pages/subscribers#abonnees-laten-weten-dat-er-iets-is-bewerkt).

Het eigenlijke bericht dat abonnees krijgen, wordt per statuspagina en per kanaal met een sjabloon opgebouwd — e-mail, sms, Slack en Microsoft Teams hebben elk een eigen sjabloon voor de gebeurtenis **Incidentnotitie aangemaakt**, met variabelen voor de naam en de URL van de statuspagina, de link naar de details, de getroffen middelen, de ernst en de titel van het incident, de tekst van de notitie, de labels, getroffen statuspagina's en aangepaste velden van het incident, en een afmeldlink per abonnee. De standaardberichten per e-mail, in Slack en in Microsoft Teams tonen ook de aangepaste velden van het incident die zijn gemarkeerd met **Opnemen in meldingen aan abonnees**, met hun huidige waarden. Zie [Abonnees en aankondigingen](/docs/status-pages/subscribers) voor hoe die sjablonen en kanalen worden ingesteld.

## Goedkeuring van openbare notities

Een project kan zijn openbare notities laten goedkeuren voordat klanten ze lezen, zodat iemand een update, bijvoorbeeld over een beveiligingslek, controleert voordat hij de deur uitgaat. Goedkeuring staat uit tot een Projecteigenaar of Projectbeheerder haar aanzet en kiest wie goedkeurt: in **Incidenten → Instellingen → Sjablonen en notities → Goedkeuring van openbare notities** voor incidenten en incidentepisodes, en in **Gepland onderhoud → Instellingen → Goedkeuring van openbare notities** voor onderhoudsgebeurtenissen. Zie [Goedkeuring van openbare notities](/docs/incidents/settings#goedkeuring-van-openbare-notities).

Zolang ze aanstaat, zegt de editor dat de notitie wordt gepubliceerd zodra ze is goedgekeurd en noemt hij wie haar goedkeurt, en wordt **Update plaatsen** **Ter goedkeuring versturen**. De notitie wordt opgeslagen met de badge **Wacht op goedkeuring** en toont eronder wie haar kan goedkeuren en, bij meerdere stappen, op welke ze wacht. Tot ze is goedgekeurd, geldt voor een notitie:

- ze staat op geen enkele statuspagina, en in geen van hun RSS- en Atom-feeds;
- ze laat geen abonnee iets weten: haar melding gaat uit wanneer ze wordt gepubliceerd, als **Abonnees van de statuspagina een melding sturen** was aangevinkt. Zie [Openbare notities die op goedkeuring wachten](/docs/status-pages/subscribers#openbare-notities-die-op-goedkeuring-wachten);
- ze wordt niet in de Slack-, Microsoft Teams-, Mattermost- of Matrix-kanalen van het incident geplaatst, en de eigenaren horen er pas van wanneer ze is gepubliceerd;
- ze start geen workflow en blijft buiten wat OneUptime AI leest, zodat ze nooit opduikt in een opgestelde notitie;
- haar afbeeldingen zijn alleen voor de leden van het project te zien.

Elke nieuwe openbare notitie wacht, waar ze ook wordt geschreven: in het dashboard, via de API, door een workflow of OneUptime AI, vanuit Slack, Microsoft Teams of Mattermost, door de herinnering van een SLA-regel of met een statuswijziging.

**Goedkeuren en afwijzen.** De mensen die de stap noemt waarop een notitie wacht, en de leden van de teams die hij noemt, zien **Goedkeuren** en **Afwijzen** bij de notitie, en horen via de meldingsinstellingen die ze kozen dat ze wacht: zie [Goedkeuring van openbare notities](/docs/notifications/notification-settings#goedkeuring-van-openbare-notities). Bij de laatste stap wordt **Goedkeuren** **Goedkeuren en publiceren**, en de notitie wordt meteen gepubliceerd, gedateerd op het moment van publicatie, tenzij haar tijd bij het schrijven is gekozen. Eenmaal gepubliceerd draagt ze de badge **Goedgekeurd** en een regel die noemt wie haar goedkeurde, en haar item in de feed en haar bericht in de kanalen van het incident eindigen met dezelfde namen. **Afwijzen** vraagt **Waarom wijst u haar af?**, en wie de notitie schreef, ziet de reden. Niemand keurt een notitie goed of af die hij zelf verstuurde, niemand keurt twee stappen van dezelfde notitie goed, en een API-sleutel keurt niets goed: goedkeurders zijn mensen.

**Opnieuw versturen.** Een afgewezen notitie blijft van statuspagina's af, gemarkeerd als **Afgewezen**. Wie haar mag bewerken, kan haar aanpassen of haar ongewijzigd versturen met **Opnieuw ter goedkeuring versturen**; in beide gevallen begint haar goedkeuring weer bij de eerste stap. Ook het bewerken van een notitie die nog wacht, start haar goedkeuring opnieuw: een goedkeuring geldt voor de woorden die eraan werden voorgelegd.

**Een gepubliceerde notitie bewerken.** Ook een bewerking wacht. Het bewerkformulier zegt dat, en **Bewerking ter goedkeuring versturen** slaat haar op. Statuspagina's blijven de notitie tonen zoals ze werd goedgekeurd, de notitie toont de bewerking onder **Voorgestelde bewerking**, gemarkeerd als **Bewerking wacht op goedkeuring** of, na afwijzing, **Bewerking afgewezen**, en **Bewerking intrekken** laat haar vallen. De bestanden van een gepubliceerde notitie kunnen niet veranderen zolang goedkeuring aanstaat: plaats in plaats daarvan een nieuwe notitie met de bestanden. Een bewerking die wordt verstuurd terwijl iemand over de notitie beslist, wordt niet opgeslagen: vernieuw de pagina en doe haar opnieuw.

**Goedkeuring uitzetten.** Vanaf dan worden nieuwe notities gepubliceerd zodra ze worden geplaatst. Een notitie die nog wachtte of werd afgewezen, biedt iedereen die haar mag bewerken **Nu publiceren**, dat haar ongewijzigd publiceert, zonder goedkeuring, en de feed vermeldt dat.

**Vanuit Slack, Microsoft Teams en Mattermost.** Het formulier om een notitie toe te voegen zegt dat een openbare notitie op de statuspagina wordt geplaatst zodra ze is goedgekeurd. Wie er een verstuurt, hoort dat ze ter goedkeuring is verstuurd en op wie ze wacht: in een bericht dat alleen die persoon ziet in Slack en Mattermost, en in het gesprek in Microsoft Teams. Een notitie die uit een 📣- of 📢-reactie wordt opgeslagen, zegt hetzelfde in haar bevestiging. Het kanaal hoort van de notitie wanneer ze wordt gepubliceerd.

**Goedkeuren vanuit Slack, Microsoft Teams en Mattermost.** Goedkeurders die Slack, Microsoft Teams of Mattermost aanzetten voor **Goedkeuring van openbare notities** onder **Gebruikersinstellingen → Meldingsinstellingen** krijgen de notitie daar, in een direct bericht van OneUptime: wie haar stuurde, op welke stap ze wacht, en knoppen om haar goed te keuren, af te wijzen of in OneUptime te openen. Een klik beslist als het OneUptime-account waarmee hun chataccount is verbonden, volgens dezelfde regels als de knoppen bij de notitie, en ook daar vraagt een afwijzing om een reden. Alleen zij zien het antwoord. Heeft iemand anders eerst beslist, of zijn de notitie of haar stappen veranderd nadat het bericht is verstuurd, dan wordt er niets beslist en zegt het antwoord wat er is gebeurd. Zodra over de notitie is beslist, verandert het bericht van elke goedkeurder erover en zegt het wat er is gebeurd; alleen de link naar OneUptime blijft. Veranderen de goedkeuringsstappen terwijl ze wacht, dan veranderen de berichten over een stap waarop ze niet meer wacht op dezelfde manier, en ook het bericht van iedereen die haar stap niet meer vraagt; wie ze nu nodig heeft, krijgt een eigen bericht met de knoppen. Zie [Slack](/docs/workspace-connections/slack), [Microsoft Teams](/docs/workspace-connections/microsoft-teams) en [Mattermost](/docs/workspace-connections/mattermost).

De feed legt elke stap vast als een item van het type `PublicNoteApproval`: een notitie die ter goedkeuring is verstuurd, goedgekeurd of afgewezen, een ingetrokken bewerking of een notitie die zonder goedkeuring is gepubliceerd. Deze items worden niet in chatkanalen geplaatst; de gepubliceerde notitie wel.

## De incidentfeed

De kaart **Incidentfeed** staat onderaan de linkerkolom op de pagina **Overzicht** van het incident. Het is het verhaal van het incident als tijdlijn. Elke dag heeft een kop met de datum, zegt wanneer het vandaag of gisteren is en noemt de tijdzone van de tijden: die uit uw gebruikersinstellingen, anders die van uw browser. Elk item toont het tijdstip waarop het gebeurde, tenzij het item erboven in dezelfde minuut gebeurde, en in het laatste uur ook hoe lang geleden; wijs het tijdstip aan voor de volledige datum en tijd. Naast het tijdstip staan het pictogram van het soort item en een zin die begint met de avatar en naam van wie het veroorzaakte. Wat iemand schreef, zoals een notitie of een hoofdoorzaak, staat apart in een kaart onder die zin. Drie of meer items van hetzelfde soort achter elkaar binnen vijf minuten, zoals bereikbaarheidsupdates, meldingen aan eigenaren of abonnees of uitgevoerde regels, worden onder het eerste samengevouwen, achter een knop die de rest toont. Standaard staan de nieuwste items bovenaan.

Sommige items dragen extra details — een melding aan eigenaren noemt bijvoorbeeld de eigenaren die ze bereikte en de eigenaren die ze niet bereikte, met de reden, en een melding aan abonnees noemt elke statuspagina waarnaar ze ging, met per kanaal het aantal verstuurde en mislukte berichten en het onderwerp waarmee de e-mail uitging, gevolgd, als ze er berichten mee verstuurde, door de waarden van aangepaste velden die ze in een bericht zette, onder **Custom fields sent**. Die details klappen open onder het item: **Eigenaren tonen** bij een melding aan eigenaren, **Volledig rapport tonen** bij de hoofdoorzaak die een AI-onderzoek plaatste, en **Details tonen** bij de andere. **Details verbergen** klapt ze weer dicht.

Een notitie schrijf je boven aan de kaart, in de editor van de notitiepagina's, zodat het incident en zijn tijdlijn in beeld blijven terwijl je schrijft:

- **Schrijf een privénotitie…** — de editor van de pagina **Privénotities**, geopend vanaf de regel met die tekst: schrijf de notitie, en daarna **Notitie toevoegen**.
- **Openbare notitie toevoegen** — de editor van de pagina **Openbare notities**, geopend naast die regel of met **Update plaatsen** boven aan de pagina: schrijf de notitie, en daarna **Update plaatsen**. Sjablonen, **Concept met AI**, bijlagen, **Abonnees van de statuspagina een melding sturen** met wie de notitie bereikt, en **Voorbeeld** zijn er allemaal. De notitie wordt nu geplaatst; om haar terug te dateren, kies je **Nu geplaatst**.

De geopende editor zegt altijd welke van de twee je schrijft. **Privé** en **Openbaar** daarin maken van wat je schreef het andere soort, tenzij je al aan een notitie van dat soort bent begonnen: dan gaan ze naar dat concept, en blijft je tekst waar die was. Wie maar één soort mag schrijven, krijgt die aangeboden. Voor iemand die geen van beide mag schrijven, is **Update plaatsen** vergrendeld, met de naam van de ontbrekende machtiging. Nadat een notitie is geplaatst, klapt de editor in en toont de feed haar.

De kop van de kaart heeft ook een menu **Acties**, zodat je kunt handelen zonder de tijdlijn te verlaten:

- **Runbook uitvoeren** — start een [runbook](/docs/runbooks/index) voor dit incident.
- **Bereikbaarheidsbeleid uitvoeren** — roep op verzoek een beleid op, of meerdere tegelijk. Elk gekozen beleid roept zijn mensen op totdat een van hen antwoordt of het incident is opgelost, ook als iemand het incident al heeft bevestigd. Bij een opgelost incident staat het uit, en een gearchiveerd beleid, dat niemand oproept, wordt niet aangeboden. Zet **Als waarnemers oproepen** aan om de mensen van elk beleid in plaats daarvan op de hoogte te houden: hun antwoord zegt alleen dat ze de oproep hebben gezien, en het incident wordt niet bevestigd.

Al het andere zit achter de knop **⋯** ernaast, dezelfde knop **Meer opties** die de kop van een tabelkaart heeft, zodat de kop zo weinig mogelijk knoppen toont:

- **Nieuwste eerst** / **Oudste eerst** — de volgorde waarin de feed wordt gelezen. Een vinkje markeert de gebruikte volgorde, en je browser onthoudt de keuze voor de feed van elk incident.
- **Filteren op gebeurtenistype** — een dialoogvenster met de gebeurtenistypen van de feed, elk met het pictogram dat de items ervan dragen, en een zoekvak als de lijst lang is. Vink de typen aan die je wilt zien en kies **Filters toepassen**; zonder vinkjes wordt elk gebeurtenistype getoond. Zolang de feed gefilterd is, zegt een vak erboven hoeveel gebeurtenistypen hij toont, met een label voor elk, **Filters bewerken** en **Filters wissen**. Het filter wordt niet opgeslagen: verlaat het incident en de feed toont weer alles.
- **Vernieuwen** — haalt de feed opnieuw op.

> [!NOTE]
> **De feed is alleen-toevoegen, en het is niet je auditlog.** De API staat toe dat feeditems worden aangemaakt en gelezen, maar niet dat ze worden bijgewerkt of verwijderd, zodat niemand stilletjes de geschiedenis van een incident kan herschrijven. Hij is ook niet blijvend: op installaties met facturering worden feedrijen ouder dan drie jaar verwijderd. Voor een duurzaam verslag van wie wat veranderde, gebruik je **Geavanceerd → Auditlogboeken** in het zijmenu van het incident.

## Wat de feed vastlegt

Feeditems worden geschreven door de incidentservice zelf, door beide notitieservices, door de statustijdlijn, door wijzigingen van eigenaren en leden, door het koppelen en ontkoppelen van waarschuwingen, door de regelmotoren, door de uitvoering van de bereikbaarheidsdienst, door de uitvoerders van het AI-onderzoek en het postmortem, en door de cronjobs voor meldingen. De gebeurtenistypen omvatten:

- **Het incident zelf** — `IncidentCreated`, `IncidentUpdated`, `IncidentStateChanged`. Een item `IncidentUpdated` legt vast wat een bewerking veranderde: de titel, de beschrijving, de hoofdoorzaak, de herstelnotities, de labels, de ernst, de monitoren en de status die erop werd gezet, en de statuspagina's die aan het bereik van het incident werden toegevoegd of eruit werden verwijderd. Het heeft een regel voor elke waarde die veranderde en geen voor een waarde die ongewijzigd werd opgeslagen, dus een kaart opslaan zonder dat er iets is veranderd, of een API-client of een workflow die het incident terugschrijft zoals het is, voegt helemaal geen item toe. Tekst die hetzelfde leest, is hetzelfde (regeleinden en de spaties eromheen daargelaten), en labels zijn dezelfde set in elke volgorde; een waarde die werd gewist, leest als verwijderd, en alle labels eraf halen als "All labels removed.". De items **Alert updated** van een waarschuwing werken op dezelfde manier.
- **Notities en verslagen** — `PublicNote`, `PublicNoteApproval`, `PrivateNote`, `RootCause`, `RemediationNotes`, `PostmortemNote`. Een item `PostmortemNote` wordt geschreven wanneer de notitie van het postmortem verandert, niet elke keer dat het postmortem wordt opgeslagen.
- **Personen** — `OwnerUserAdded`, `OwnerTeamAdded`, `OwnerUserRemoved`, `OwnerTeamRemoved`, `IncidentMemberAdded`, `IncidentMemberRemoved` en `ChannelMemberAdded`, getoond als **Kanaallid toegevoegd**, voor iemand die vanaf de pagina van het incident aan zijn Slack-, Mattermost- of Matrix-kanaal is toegevoegd. Zie [Wie er in het kanaal van een record zit](/docs/workspace-connections/slack#wie-er-in-het-kanaal-van-een-record-zit).
- **Gekoppelde waarschuwingen** — `AlertLinked` en `AlertUnlinked`, getoond als **Waarschuwing gekoppeld** en **Waarschuwing ontkoppeld**.
- **Meldingen** — `OwnerNotificationSent`, `SubscriberNotificationSent`, `OnCallPolicy`, `OnCallNotification`.
- **Automatisering** — `LabelRuleExecuted`, `OwnerRuleExecuted`, `PrivacyRuleExecuted`, `OnCallRuleExecuted`, `AutoRemediation` en `EpisodeNotOpened`, getoond als **Episode niet geopend**, wanneer een groeperingsregel bij het incident paste maar er geen episode voor kon openen: de vermelding zegt waarom, en het incident zit in geen episode tot je het aan een episode toevoegt.
- **Videogesprekken** — `VideoCallStarted`, `VideoCallFailed`, `VideoCallTranscriptAdded`, `VideoCallTranscriptRemoved` en `VideoCallSummary`: een gesprek dat voor het incident is gestart, met de deelnamelink, de reden waarom een provider er geen kon starten, de transcriptie van een gesprek, door iemand toegevoegd, bij de provider gelezen of verwijderd, of wat OneUptime AI erin heeft gelezen, wat ook in de kanalen van het incident wordt geplaatst. Zie [Videogesprekken](/docs/workspace-connections/video-calls).

Bereikbaarheidsitems vertellen hoe elke oproep verliep. Het item van een oproep wordt geschreven terwijl de meldingen ervan worden verstuurd, voordat OneUptime weet of ze aankomen, en noemt de kanalen waarlangs ze worden verstuurd: "On-call policy Payments is paging Nitin Kumar via push notification and email at Level 1 of 3." Een melding die de "Hoe ik bereikbaar ben" van de persoon later verstuurt, zoals een telefoontje tien minuten later, krijgt een eigen item ("… is paging Nitin Kumar again via phone call …"), en dat geldt ook voor een melding die niet verstuurd kon worden ("… could not page Nitin Kumar via email …"). Een oproep die de persoon niet aannam krijgt er ook een, zodra Twilio meldt dat hij onbeantwoord bleef of dat de lijn in gesprek was: "Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3." Een oproep die de voicemail aannam, telt ook als niet beantwoord, en de regel zegt of er een bericht is ingesproken: "… It went to voicemail, and a message was left." Elk kanaal wordt één keer per oproep genoemd, zodat een push die zich herhaalt tot iemand antwoordt niet elke minuut een regel toevoegt. Een antwoord noemt de melding waaruit het kwam: "Nitin Kumar acknowledged the page from on-call policy Payments at Level 1 of 3 via phone call." Een oproep die op een andere manier is bevestigd, zoals in OneUptime zelf of in de app OneUptime On-Call, noemt geen kanaal. De feed zegt nooit waarom een melding niet verstuurd kon worden, omdat de reden van een provider een telefoonnummer of een e-mailadres kan bevatten: de **Meldingslogboeken** van het incident en de eigen **Bereikbaarheidslogboeken** van de persoon laten zien waarom.

Elk type krijgt zijn eigen pictogram, zodat je een lange feed kunt doorlopen en de statuswijzigingen uit het geklets kunt pikken. Door AI gegenereerde analyses van de hoofdoorzaak worden apart gemarkeerd en in een beperkte Markdown-modus weergegeven. Het item **Incident aangemaakt**, het item dat een nieuwe titel vastlegt en de items voor het toetreden tot of verlaten van een episode tonen een titel precies zoals hij is getypt: ze escapen `\`, `[`, `]`, `*`, `_`, `~`, backticks en \< erin, zodat een titel geen afbeelding, ruwe HTML, Slack-vermelding zoals \<!here\>, link waarvan de tekst verbergt waar hij heen gaat, of vette, cursieve of codetekst kan worden. Een adres in een titel verschijnt nog steeds als link naar datzelfde adres.

Elk item noemt wie de wijziging heeft gedaan: de persoon, met diens foto, of, bij een wijziging met een API-sleutel van het project, zoals een incident dat Jira Automation via de API opent of een notitie die een script plaatst, de sleutel, met de naam die hij toen had en gemarkeerd als **API-sleutel**, zoals het auditlogboek hem noemt. Een wijziging die OneUptime zelf heeft gedaan, via een regel of een meldingsjob, noemt niemand. Het bericht ervan in de Slack- en Microsoft Teams-kanalen van het incident begint met dezelfde persoon of sleutel, nooit met de persoon over wie het item gaat; wie daar zijn account heeft gekoppeld, wordt genoemd zoals die werkruimte hem kent. Als een workflow of een monitor iemand een rol geeft, noemt het item de workflow of de monitor, en wie zichzelf een rol geeft, staat erbij als degene die hem op zich nam. De naam van iedere persoon linkt naar diens pagina onder **Gebruikers**.

Een waarschuwing koppelen wordt ook op de waarschuwing vastgelegd. Waarschuwingen hebben een eigen feed, waarin dezelfde wijziging verschijnt als **Gekoppeld aan incident** (`LinkedToIncident`) of **Ontkoppeld van incident** (`UnlinkedFromIncident`), met de naam van het incident. Alleen de items **Waarschuwing gekoppeld** en **Waarschuwing ontkoppeld** van het incident worden in Slack en Microsoft Teams geplaatst, zodat elke koppeling één keer wordt aangekondigd. Een incident dat vanuit waarschuwingen wordt gemeld, krijgt één item **Waarschuwing gekoppeld** dat ze allemaal noemt in plaats van één per waarschuwing, en de titel van een privéwaarschuwing of privé-incident wordt weggelaten uit het item aan de andere kant. Zie [Gekoppelde waarschuwingen](/docs/incidents/linked-alerts).

Feeds respecteren de privacy van incidenten: bij privé-incidenten worden feeds op dezelfde manier gefilterd als het incident.

## Eigenaren

Eigenaren zijn de mensen en teams die verantwoordelijk zijn voor een incident. Zij zijn het doel van de meldingen over alles wat ermee gebeurt — en zij zijn de reden dat een incident niet onopgemerkt blijft terwijl iedereen aanneemt dat iemand anders ermee bezig is.

Open **Team → Eigenaren** in het zijmenu van het incident. De kaart **Eigenaren** toont een badge met een teller en beschrijft eigenaren als de mensen en teams die verantwoordelijk zijn voor dit incident en die bericht krijgen over wijzigingen, met een lopende telling zoals "2 people · 1 team". Eigenaren verschijnen als overlappende avatars; als je er een aanwijst, zie je het e-mailadres van de persoon of wordt het item als **Team** gemarkeerd. Het **Overzicht** van het incident noemt de eigenaren ook in de kop, teams eerst: tot drie, dan een link naar de rest op deze pagina. Zolang het incident open is, opent **Toevoegen** eronder, direct in de kop, dezelfde lijst als **Eigenaar toevoegen** op deze pagina: klik op een persoon of een team om er een eigenaar van te maken; de kop noemt die meteen, en de lijst blijft open voor de volgende. Zolang een open incident geen eigenaren heeft, staat op hun plek **Toevoegen**, dat dezelfde lijst opent; een opgelost incident toont **Geen**.

- Klik op **Eigenaar toevoegen** om een kiezer te openen met een zoekvak voor mensen of teams.
- Klik op het verwijderelement op een avatar om de bevestiging **Eigenaar verwijderen** te openen, en dan op **Verwijderen**.
- Zijn er nog geen eigenaren, dan zegt de kaart dat en nodigt ze je uit een teamgenoot of een team toe te voegen, zodat die bericht krijgen over wijzigingen.

Gebruikers die eigenaar zijn en teams die eigenaar zijn, zijn aparte records — een team toevoegen maakt elk lid van dat team eigenaar voor meldingen, zonder ze afzonderlijk te noemen. Via de API zijn het `/api/incident-owner-user` en `/api/incident-owner-team`.

Alleen de eigen teams en leden van je project kunnen eigenaar zijn. De kiezer biedt alleen hen aan, en eigenaren die via de API, Terraform of een workflow worden toegevoegd, worden aan hetzelfde gehouden: een team uit een ander project, of iemand die geen lid is van het project, wordt geweigerd.

## Hoe eigenaren worden toegewezen

Er zijn vijf routes naar de lijst met eigenaren:

- **Bij het melden** — wie een incident meldt, wordt eigenaar, en **Eigenaren**, onder **Meer velden** in **Incident melden**, voegt er meer toe: elk team waarvan diegene lid is, staat er één klik onder. Zie [Wie de eigenaar wordt](/docs/incidents/declaring-incidents#wie-de-eigenaar-wordt).
- **Vanuit een incidentsjabloon** — sjablonen hebben een veld **Eigenaren**: de mensen en teams die eigenaar zijn van het incident en bericht krijgen als het wordt aangemaakt of bijgewerkt, gekozen uit dezelfde lijst als **Eigenaar toevoegen**. Een incident aanmaken vanuit het sjabloon vult ze vooraf in, en ze worden toegevoegd voordat de Slack- en Microsoft Teams-kanalen van het incident worden aangemaakt, zodat een meldingsregel die vraagt wie eigenaar is van het incident, hen vindt, en een regel die de eigenaren van een incident in een nieuw kanaal uitnodigt, hen ook uitnodigt. Het dashboard, en de stap **Incident aanmaken (één record)** van een workflow met een gekozen **Incidentsjabloon**, voegen ze toe zonder de melding "je bent toegevoegd"; een [formulier](/docs/forms/on-submit) met een sjabloon laat het hun wel weten, en houdt de melding **Incident aangemaakt** van het incident vast tot ze zijn toegevoegd. Zie [Een incident melden](/docs/incidents/declaring-incidents).
- **Vanuit Incident-eigenaarregels** — overeenkomende regels voegen bij het aanmaken automatisch eigenaren toe, en opnieuw wanneer het ernstniveau of de labels van het incident veranderen.
- **Bij het aanmaken via de API** — gebruikers en teams die als eigenaar met de aanmaakaanroep worden meegegeven, worden op dezelfde manier toegevoegd, voordat de kanalen worden aangemaakt, en zonder de melding "je bent toegevoegd".
- **By hand** — het element **Eigenaar toevoegen** op de pagina **Eigenaren**, op elk moment tijdens het incident, of **Toevoegen** onder de eigenaren in de kop van het **Overzicht** zolang het open is.

Dezelfde persoon twee keer toevoegen kan geen kwaad; eigenaren die al zijn toegewezen, worden niet gedupliceerd.

## Incident-eigenaarregels

**Incident-eigenaarregels** wijzen automatisch gebruikers en teams als eigenaar toe wanneer overeenkomende incidenten worden aangemaakt — de routeringslaag die ervoor zorgt dat een database-incident bij het databaseteam terechtkomt zonder dat iemand erover hoeft na te denken. Je vindt ze onder **Incidenten → Regels → Eigenaarsregels**, en de rest van de incidentautomatisering wordt behandeld in [Incidentinstellingen en automatisering](/docs/incidents/settings).

Het regelformulier heeft twee stappen — **Overeenkomst**, de voorwaarden waaraan een incident moet voldoen, en dan **Eigenaren**, wat de regel toevoegt:

- **Eigenaren** — **Eigenaar toevoegen** opent één lijst met mensen en teams; klik op elk ervan om het toe te voegen, en haal een keuze weg met de **×** op het label ervan. Komt de regel overeen, dan wordt elke gekozen persoon en elk gekozen team als eigenaar toegevoegd, en eigenaren die al zijn toegewezen, worden niet gedupliceerd.
- **Eigenaren overnemen**, ingeklapt onder **Eigenaren** — wijs eigenaren toe vanuit verwante entiteiten in plaats van ze te noemen. **Eigenaren overnemen van monitoren** maakt elke eigenaar van de monitoren van het incident eigenaar van het incident, en **Eigenaren overnemen van hosts**, **Eigenaren overnemen van Kubernetes-clusters**, **Eigenaren overnemen van Docker-hosts**, **Inherit Owners From Podman Hosts** en **Eigenaren overnemen van services** doen hetzelfde voor die middelen. Als laatste in de sectie somt **Team van de maker** teams op: zit de persoon die een overeenkomend incident meldt in een ervan, dan wordt dat team ook eigenaar. Zie [Het team van de maker](/docs/configuration/label-and-owner-rules#het-team-van-de-maker).

Een nieuwe regel moet iemand toevoegen: kies minstens één eigenaar, zet een schakelaar onder **Eigenaren overnemen** aan, of zet een team onder **Team van de maker**. Ook de API en Terraform weigeren een nieuwe regel die niemand toevoegt. Zijn **Naam** wordt ingevuld vanuit de eigenaren die je kiest — of, bij een regel die alleen overneemt, vanuit zijn schakelaars (_Eigenaren overnemen van: monitoren_) — tot je zelf een naam typt. Een regel bewerken eist nooit eigenaren, dus een oudere regel die niets toevoegt, kan nog steeds worden hernoemd of uitgezet; de lijst markeert hem met **Voegt niets toe**. Zie [Label- en eigenaarsregels](/docs/configuration/label-and-owner-rules).

**Eigenaren op de hoogte stellen**, onder **Meer velden**, bepaalt of mensen het te weten komen. Laat het aan voor echte routering; zet het uit om eigenaren stil toe te voegen — handig als een regel een administratief gemak is en geen oproep.

Elke uitvoering van een regel wordt in de incidentfeed geschreven, zodat je altijd kunt zien of iemand door een regel of door een mens is toegevoegd.

Regels draaien wanneer een incident wordt gemeld, en opnieuw telkens wanneer zijn ernstniveau of labels veranderen terwijl het open is. Een incident dat wordt verhoogd naar een ernstniveau waarop een regel past, of een label krijgt waarop er een past, krijgt op dat moment de eigenaren van die regel, gemeld zoals de regel zegt, en zijn feed zegt dat de regel er nu op past, en waarom: zo neemt een team een incident over zodra blijkt dat het de hele organisatie raakt. Eigenaren worden nooit verwijderd wanneer het incident niet meer past.

## Waarover eigenaren een melding krijgen

Vijf taken sturen eigenaren meldingen, elk één keer per minuut:

| Melding                    | Wanneer                                                      | Onderwerp van de e-mail                                        |
| -------------------------- | ------------------------------------------------------------ | -------------------------------------------------------------- |
| **Incident aangemaakt**    | Ongeveer een minuut nadat het incident is gemeld.            | `[New Incident {number}] - {title}`                            |
| **Er is een notitie geplaatst** | Er wordt een openbare *of* privénotitie geplaatst.      | `[Update Incident {number}] - {title}`                         |
| **De status is gewijzigd** | Het incident gaat naar een andere status.                    | `[{State} Incident {number}] - {title}`                        |
| **Je bent toegevoegd**     | Je wordt als eigenaar toegevoegd.                            | `You have been added as the owner of Incident {number} - {title}` |
| **Nog steeds niet opgelost** | Een herinnering, gestuurd door het tijdstip van de volgende herinnering van het incident. | `[Reminder] Incident {number} is still {state} - {title}` |

Elke melding gaat uit via de kanalen die de persoon heeft aangezet in **Gebruikersinstellingen → Meldingsinstellingen** — e-mail, sms, spraakoproep, push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost of webhook — die bepalen wat er daadwerkelijk wordt verstuurd. Elke ontvanger kan elk van deze meldingen afzonderlijk uitzetten — de instellingen per gebruiker gaan over het sturen van de meldingen over een aangemaakt incident, een geplaatste notitie, een gewijzigde status, een toegevoegde eigenaar, een toegewezen lid, en een herinnering dat het nog openstaat. Wie alleen een oproep wil bij statuswijzigingen, kan precies dat krijgen. Zie [Incidentstatussen en ernstniveaus](/docs/incidents/states-and-severities) voor wat een statuswijziging betekent. Stopt OneUptime terwijl het een melding verstuurt, dan krijgen de mensen bij wie het nog niet was aangekomen die zodra OneUptime terug is, een paar minuten later, en niemand krijgt hem twee keer.

**Incidenten zonder eigenaar zijn niet stil.** Heeft een incident helemaal geen eigenaren, dan vallen de meldingstaken terug op de Projecteigenaren, zodat er niets verloren gaat. De melding **Incident aangemaakt** wacht eerst op de eigenaren van het incident: ze gaat ongeveer een minuut nadat het incident is gemeld naar alle eigenaren die het dan heeft, ook eigenaren die een script, een workflow of de API direct na het aanmaken toevoegt, en alleen naar de Projecteigenaren als het er dan nog geen heeft. Wie al door de dienstoproep van het incident is bereikt, krijgt geen tweede melding. Start OneUptime opnieuw terwijl het incident wordt gemeld, dan gaat de melding toch uit, hooguit een paar minuten later.

**De feed laat achteraf zien wie bericht kreeg.** Onder **Eigenaren tonen** noemt het item van de melding de eigenaren die ze bereikte en de eigenaren die ze niet bereikte, met de reden, bijvoorbeeld dat de melding uitstaat in hun instellingen. Bereikte ze niemand, dan zegt het item dat. Een melding die standaard uitstaat, zoals die over een notitie, laat geen item achter zolang geen enkele eigenaar haar heeft aangezet. De kaart **Wie bericht kreeg** op het **Overzicht** laat zien via welk kanaal ieder bericht kreeg, en wat mislukte.

## Volgende stappen

:::cards
- [Incidentinstellingen en automatisering](/docs/incidents/settings): Eigenaarsregels, notitiesjablonen en de rest van de automatisering.
- [Abonnees en aankondigingen](/docs/status-pages/subscribers): Waar openbare notities terechtkomen en wie ze ontvangt.
- [Eén statuspagina per doelgroep](/docs/status-pages/one-status-page-per-audience): Welke statuspagina's de notities van een incident bereiken.
- [Incidentstatussen en ernstniveaus](/docs/incidents/states-and-severities): De toestandsmachine die de helft van de feed aandrijft.
:::
