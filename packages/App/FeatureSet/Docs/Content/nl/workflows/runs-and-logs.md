# Workflow-uitvoeringen

Elke keer dat een workflow draait, slaat OneUptime op wat er gebeurde — wanneer hij draaide, of het lukte en wat elk blok ontving en teruggaf. Dat verslag heet een **uitvoering**. Met uitvoeringen bevestig je dat een workflow werkte, spoor je fouten op in een workflow die niet werkte en kijk je terug op eerdere activiteit.

:::cards
- [Statussen van een uitvoering](#statussen-van-een-uitvoering): Wat Gepland, Wachten, Uitgevoerd en de andere statussen betekenen.
- [Een uitvoering lezen](#een-uitvoering-lezen): Volg het pad dat een uitvoering nam, blok voor blok.
- [Horen wanneer een workflow mislukt](#horen-wanneer-een-workflow-mislukt): De eigenaren horen het één keer, en nog één keer wanneer hij weer werkt.
- [Problemen oplossen](#problemen-oplossen): Een workflow die niet draaide, een blok dat nooit draaide, een waarde die leeg binnenkwam.
:::

## Waar je ze vindt

| Pagina                                               | Wat je ziet                                                                                        |
| ---------------------------------------------------- | -------------------------------------------------------------------------------------------------- |
| **Workflows → Uitvoeringen**             | Elke uitvoering van elke workflow in het project. Filter op workflownaam, status en tijd.          |
| **Workflow → Uitvoeringen**              | Alleen de uitvoeringen van deze ene workflow. Deze heeft een filter **Uitvoerings-ID** in plaats van een workflowfilter. |
| **Eén uitvoering**                                   | Geopend met de knop **Logboeken bekijken** op een rij — de rijen zelf zijn niet klikbaar.          |

Als je een uitvoering vanuit de **Bouwer** start, opent dezelfde weergave **Workflow-uitvoering**, die de uitvoering al volgt, zodat je haar ziet gebeuren in plaats van haar achteraf te moeten zoeken.

Om een uitvoering opnieuw te proberen met dezelfde waarden, druk je op Opnieuw uitvoeren in de weergave ervan of in het ⋯-menu van de rij. Een nieuwe uitvoering start bij de trigger met waarmee die uitvoering begon, zodat de payload van een webhook niet opnieuw hoeft te worden verzonden, en voert de workflow uit zoals die nu is, zodat je een stap kunt wijzigen en het meteen kunt proberen. De stappen worden echt uitgevoerd, en zolang de workflow uit staat is het een testuitvoering. Het paneel voor het uitvoeren van de workflow in de Builder biedt de waarden van de laatste uitvoering op dezelfde manier aan. De test van één stap wordt opnieuw uitgevoerd vanuit de stap. Een uitvoering die begon met meer dan 1 MB aan waarden kan niet opnieuw worden uitgevoerd, en een uitvoering van voordat OneUptime deze waarden bewaarde ook niet. Ze zijn versleuteld en niemand kan ze via de API lezen.

## Statussen van een uitvoering

```mermaid title="De statussen die een uitvoering doorloopt"
stateDiagram-v2
    state "Gepland" as Scheduled
    state "Actief" as Running
    state "Wachten" as Waiting
    state "Uitgevoerd" as Executed
    state "Fout" as Failed
    state "Time-out" as TimedOut
    [*] --> Scheduled: de trigger<br/>gaat af
    Scheduled --> Running: een uitvoerder<br/>pakt haar op
    Scheduled --> Failed: niet binnen<br/>5 minuten<br/>opgepakt
    Running --> Waiting: een Sleep-blok
    Waiting --> Running: de tijd is om
    Running --> Executed: ze bereikte<br/>het einde
    Running --> Failed: een blok stopte<br/>de uitvoering
    Running --> TimedOut: haar tijd was op
    Executed --> [*]
    Failed --> [*]
    TimedOut --> [*]
```

| Status                              | Wat het betekent                                                                                                                                                                                                                                                      |
| ----------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Gepland**                         | De trigger ging af en de uitvoering staat in de wachtrij voor een uitvoerder. Meestal een fractie van een seconde. Een uitvoering die na 5 minuten nog gepland is, mislukt: niets heeft haar opgepakt.                                                               |
| **Actief**                          | De workflow is bezig.                                                                                                                                                                                                                                                 |
| **Wachten**                         | De uitvoering staat geparkeerd op een **Pauze**-blok en gaat vanzelf verder. Tijdens het wachten bezet ze geen worker.                                                                                                                                              |
| **Uitgevoerd**                        | De uitvoering bereikte het einde zonder te mislukken. Dit is de geslaagde status: het label zegt **Uitgevoerd**, niet «Geslaagd».                                                                                                                                      |
| **Fout**                            | Een blok stopte de uitvoering, of mislukte terwijl er niets op zijn uitgang **Fout** was aangesloten. Wordt ook gebruikt als een uitvoering in de wachtrij nooit wordt opgepakt, als de hervatting van een slapende uitvoering verloren gaat en als de workflow werd uitgezet of gearchiveerd terwijl de uitvoering op een **Pauze**-blok wachtte. |
| **Time-out**                        | De uitvoering duurde langer dan toegestaan: standaard 2 minuten. Zie [Hoe lang een run mag duren](/docs/workflows/configuration#hoe-lang-een-run-mag-duren).                                                                                                            |
| **Uitvoering overschrijdt huidig abonnement** | Het project heeft zijn workflow-uitvoeringen voor de laatste 30 dagen opgebruikt, of het abonnement is niet betaald. De uitvoering wordt vastgelegd maar niet uitgevoerd, en telt niet mee voor die uitvoeringen. Alleen OneUptime Cloud.                   |
| **Niet gepland**                    | De workflow is opgeslagen met een schema dat geen geldige cron-expressie is, of dat een variabele noemt die er geen bevat. Het nieuwe schema is niet ingesteld: de workflow houdt het schema dat hij had, als hij er een had. Het logboek van de rij zegt wat er mis is. Dit is geen uitvoering, dus het telt niet mee voor de workflow-uitvoeringen van je abonnement. |

Een blok dat zijn uitgang **Fout** neemt — een API-blok dat een 4xx kreeg, bijvoorbeeld — laat de uitvoering alleen mislukken als er niets op **Fout** is aangesloten. Zijn daar blokken aangesloten, dan draaien die, en de uitvoering kan toch als **Uitgevoerd** eindigen. Is er niets aangesloten, dan loopt de rest van de uitvoering door, daarna eindigt ze als **Fout**, en de laatste regel van haar **Full Log** noemt het blok. Hoe dan ook wordt de stap zelf rood getekend, zodat je hem vindt.

## Een uitvoering lezen

Klik op **Logboeken bekijken** bij een uitvoering om haar te openen. De weergave **Workflow-uitvoering** heeft twee tabbladen, **Stappen** en **Full Log**.

### Het tabblad Stappen

Het pad dat de uitvoering nam, met één genummerde kaart per blok, in de volgorde waarin ze draaiden. Zonder iets te openen toont elke kaart:

- De titel en de ID van het blok, of het **Geslaagd** of **Mislukt** is, en hoe lang het duurde.
- Welke uitgang het nam, met de naam die het canvas eraan geeft, en waar die naartoe leidde: het nummer en de naam van de volgende stap, of een notitie dat er niets op is aangesloten, zodat de uitvoering of die tak daar eindigde. Een stap waar ze naartoe leidde maar die nooit draaide, zegt **(did not run)**. De uitgang Error wordt rood getekend; Yes en No zijn gewoon de weg die de uitvoering ging. Houd de muis boven de naam van de uitgang om te zien wat die betekent.
- De fout van de stap, als die mislukte, en eventuele waarschuwingen erover — bijvoorbeeld een `{{…}}`-verwijzing die tot niets werd opgelost.

Open een kaart voor twee blokken met details:

| Blok         | Wat het toont                                                                                                                                                                                                   |
| ------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Ontvangen** | De instellingen die het blok kreeg, op naam en in de volgorde van zijn instellingenlijst, nadat alle variabelen waren ingevuld. Een instelling die naar een andere stap of een variabele verwijst, toont de verwijzing naast de waarde die ze werd, en **Did not resolve** als ze niets werd. |
| **Returned** | Wat het opleverde, met de ID van elke waarde (het laatste deel van een `returnValues`-verwijzing). Lijsten en objecten worden ingesprongen getoond.                                                             |

Mislukte stappen, stappen met een waarschuwing en de enige stap van een uitvoering staan meteen open. De teller van het tabblad **Stappen** wordt rood als er iets mislukte en oranje als een stap een waarschuwing heeft.

Een paar uitvoeringen lezen anders:

- **Een testrun.** Een uitvoering die iemand met **Workflow uitvoeren** of **Run just this step** startte terwijl de workflow uit stond, zegt bovenaan **Testrun**, met wie hem startte, en beide lijsten met uitvoeringen markeren hem als **Testrun** naast zijn status. Zijn blokken draaiden echt; alleen de trigger van de workflow was gepauzeerd. Filter op **Testrun** om alleen de testruns te tonen, of alleen de andere.
- **Een test van één stap.** Een uitvoering die met **Run just this step** is gestart, zegt bovenaan **Only this step ran**. De stappen ervoor draaiden niet, dus waarden die ze daaruit leest ontbreken (verwacht daarvoor een waarschuwing **Did not resolve**), en de stappen erna zeggen **(not run in this test)**. Gebruik **Workflow uitvoeren** om het hele pad te proberen.
- **Een uitvoering die tussen stappen stopte.** Stopte de uitvoering om een reden die geen enkele stap verklaart — haar tijd liep tussen twee stappen af, of ze mislukte vóór haar eerste stap —, dan eindigt het pad met **The run stopped here** en de reden.
- **Een slapende uitvoering.** Een uitvoering die op een **Pauze**-blok wacht, eindigt met **Sleeping** en het moment waarop ze vanzelf verdergaat; de stappen na de Sleep zeggen **(not run yet)**.

De ID onder de titel van elke stap is precies wat er in een `{{local.components.<id>.returnValues.…}}`-verwijzing komt, wat dit de snelste manier maakt om een verwijzing goed te krijgen.

De getoonde waarden zijn wat het blok ontving, nadat de variabelen waren ingevuld en voordat het blok er iets mee deed, met twee uitzonderingen: geheimen en velden die het blok als gevoelig markeert, worden afgeschermd, en een waarde langer dan 4.000 tekens wordt ingekort met "… (truncated)". Een uitvoering bewaart haar laatste 100 stappen; een lange of vaak hervatte uitvoering toont een oranje notitie waar de eerdere zijn weggevallen. Uitvoeringen die zijn vastgelegd voordat de namen van uitgangen werden bewaard, tonen de uitgang met haar ID, zonder waar ze naartoe leidde.

Een waarde die een blok als gevoelig markeert, zoals de afbeeldingen die **Bestanden uit Markdown ophalen** teruggeeft, blijft afgeschermd in elk blok daarna, ook na een **Pauze**. Een later blok dat haar krijgt, toont haar afgeschermd in wat het ontving en in wat het teruggaf, en haar tekst wordt afgeschermd overal waar die voorkomt in wat de uitvoering vastlegt: een bericht dat haar bevat, of een fout die haar citeert. Korte stukken ervan die zeggen wat er werd doorgegeven, zoals de naam of het type van een bestand, blijven staan. De blokken zelf krijgen nog steeds de echte waarde.

### Het tabblad Full Log

Het ruwe logboek, regel voor regel, dat de uitvoerder schreef, inclusief alles wat de blokken zelf logden, zoals de waarde van een **Logboek**-blok of de `console.log` van een script. Gebruik het als het tabblad Stappen de fout niet verklaart.

Elke waarde die het logboek schrijft, of het nu gaat om wat een blok ontving, wat het teruggaf of wat het logde, wordt ingekort tot de eerste 65.536 tekens en eindigt met hoeveel er zijn weggelaten, zoals `… (10,420,113 more characters left out)`. De ontvangen en de teruggegeven waarden van een blok worden elk apart ingekort, zodat één lange waarde de andere niet verbergt. Geheimen en gevoelige waarden worden afgeschermd voordat een waarde wordt ingekort, zodat een waarde die door de snede zou worden gesplitst toch helemaal afgeschermd blijft.

## Een uitvoering kopiëren en downloaden

Bovenaan de weergave **Workflow-uitvoering**, naast de sluitknop, zet **Logboek kopiëren** het hele **Full Log** op je klembord, klaar om in een chat of een ticket te plakken. **Downloaden** slaat de uitvoering op als bestand:

| Download                                | Wat je krijgt                                                                                                                                                                                                                          |
| --------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Logboek downloaden**                  | Een `.txt`-bestand met het logboek zoals de uitvoerder het schreef, onder een korte kop: de naam en de ID van de workflow, de ID van de uitvoering, de status en wanneer ze was gepland, startte en eindigde. Van een heel lang logboek blijven het begin en het eind over, met ertussen een aantekening over hoeveel er is weggelaten: zie `WORKFLOW_MAX_LOG_CHARS` in de [instellingenreferentie](/docs/self-hosted/settings-reference). |
| **Uitvoering downloaden als JSON**      | Een `.json`-bestand met dezelfde feiten als gegevens, de stappen die het tabblad **Stappen** toont (wat elke stap ontving en teruggaf, en welke uitgang hij nam) en het logboek als lijst met regels. De stappen hebben dezelfde vorm waarin de API de `stepTrace` van een uitvoering teruggeeft en zijn, net als in het tabblad **Stappen**, de laatste 100 van de uitvoering. Het logboek is hetzelfde als dat van **Logboek downloaden**. |

Dezelfde twee downloads staan in het menu **⋯** van elke uitvoering in beide lijsten met uitvoeringen, zodat je een uitvoering kunt opslaan zonder haar te openen. Een uitvoering die je vanuit de **Bouwer** startte, kun je kopiëren of downloaden terwijl ze nog bezig is; je krijgt wat ze tot dan toe heeft gelogd.

Bestanden krijgen de naam van de workflow, de uitvoering en wanneer die startte, in UTC, zodat een map ermee sorteert op workflow en daarna op tijd: `nightly-sync-run-<run id>-2026-09-30T10-00-01.txt`.

Een download bevat niets wat je niet al in de uitvoering kon lezen. Geheimen en velden die een blok als gevoelig markeert, worden afgeschermd als de uitvoering wordt vastgelegd, dus ook in het bestand, en iedereen die een uitvoering kan openen, kan haar downloaden.

## Horen wanneer een workflow mislukt

Wanneer een workflow begint te mislukken, krijgen de eigenaren een e-mail met de reden en een link naar de uitvoeringen. Ze horen het één keer, niet bij elke uitvoering die mislukt, en nog één keer wanneer hij weer werkt: een uitvoering is goed gegaan en een uur lang is er geen mislukt. Een workflow zonder eigenaren laat het de Projecteigenaren weten. Wil je het via een ander kanaal horen, of helemaal niet, wijzig dan **Workflow mislukt** in je [meldingsinstellingen](/docs/notifications/notification-settings).

Zolang hij mislukt, toont de workflow **Mislukt** naast **Ingeschakeld** in **Workflows**, en zijn eigen pagina zegt sinds wanneer.

Een uitvoering die iemand met de hand startte, ook een testrun, meldt aan niemand dat hij mislukte: wie hem startte, ziet het.

Op een eigen installatie kunnen de metrics van OneUptime zelf zeggen welke workflow mislukte, voor een waarschuwing buiten OneUptime: zie [De instellingen](/docs/self-hosted/monitor-oneuptime#de-instellingen).

## Problemen oplossen

:::details Mijn workflow draaide niet
1. Controleer of de workflow **Ingeschakeld** is: de schakelaar staat bovenaan de **Bouwer**, die boven het canvas zegt dat de workflow uit staat als dat zo is. Nieuwe workflows beginnen uitgeschakeld, en zolang een workflow uit staat, start zijn trigger hem niet: alleen **Workflow uitvoeren** en **Run just this step** doen dat, als testruns. Een webhook-aanroep ervan krijgt HTTP 400 met een melding die zegt hoe je hem inschakelt.
2. Controleer bij een OneUptime-gebeurtenistrigger of de gebeurtenis echt plaatsvond: open het record en bekijk de geschiedenis ervan. Een **On Update**-trigger met **Velden om te volgen** gaat alleen af als een van die velden veranderde.
3. Controleer bij een webhook-trigger of het andere systeem naar de juiste URL stuurt. De meeste tools loggen wanneer ze een webhook versturen — kijk daar.
4. Controleer bij een schematrigger of de cron-expressie overeenkomt met de tijd die je verwacht. Schema's draaien in UTC.

Verschijnt de uitvoering wel, met de status **Uitvoering overschrijdt huidig abonnement**, dan heeft het project al zijn workflow-uitvoeringen van de laatste 30 dagen gebruikt, of is het abonnement niet betaald. Het logboek van de uitvoering noemt het aantal en de limiet van je abonnement. Dit geldt alleen voor OneUptime Cloud.
:::

:::details Een later blok draaide nooit
Een blok dat niet draait, is meestal een aansluitprobleem. Open de **Bouwer** en controleer:

- Is de uitgang van het eerdere blok aangesloten op de ingang van dit blok?
- Nam het eerdere blok een andere uitgang dan je verwachtte — **Fout** in plaats van **Succes**, of **Nee** in plaats van **Ja**? Het tabblad **Stappen** zegt welke uitgang het nam en waar die naartoe leidde, of dat er niets op is aangesloten.
:::

:::details Een waarde kwam leeg binnen, of als {{…}}-tekst
Open de uitvoering en bekijk de stap. Een verwijzing die niet werd opgelost, wordt bij de stap zelf als waarschuwing gemeld, en de instelling ervan in het blok **Ontvangen** is gemarkeerd als **Did not resolve**.

- Zie je de letterlijke tekst `{{local.components.…}}`, dan werd de verwijzing niet opgelost. Meestal is dat een typfout in de component-ID of de ID van de retourwaarde — onthoud dat het de **Identifier** van het blok is, niet de naam die erop staat. Controleer ook de spelling van `local.components` zelf: `{{local.componets.api-get-1.returnValues.response-body}}` wordt als letterlijke tekst verstuurd en de uitvoering meldt nog steeds **Uitgevoerd**. Was de uitvoering een test met **Run just this step**, dan draaide het eerdere blok helemaal niet — voer in plaats daarvan de hele workflow uit.
- Zie je **Empty text**, of een gat in een bericht, dan draaide het eerdere blok wel maar heeft het niets in dat veld. Of het record heeft daar geen waarde, wat het tabblad **Full Log** op een eigen regel vermeldt, of het blok geeft het veld niet door, waarvoor de stap waarschuwt.

Dezelfde waarschuwing staat in het tabblad **Full Log**, op een regel die begint met `Warning:`.
:::

:::details Het werkt als ik het handmatig uitvoer, maar niet vanuit de trigger
Open de **Bouwer**, klik op **Workflow uitvoeren** en vul de velden van de trigger met waarden die lijken op wat de echte trigger stuurt. Vergelijk daarna de waarden onder **Ontvangen** van die uitvoering naast elkaar met die van de echte uitvoering. Het verschil zit meestal in de naam of het type van één veld.
:::

## Een workflow opnieuw uitvoeren

Er is geen knop «deze uitvoering opnieuw proberen». Oude uitvoeringen worden nooit automatisch opnieuw gedaan, omdat hun neveneffecten — Slack-berichten, API-aanroepen, tickets — misschien niet veilig te herhalen zijn. Om het werk opnieuw te doen, repareer je de workflow en laat je de volgende echte trigger hem starten, of open je de **Bouwer** en klik je op **Workflow uitvoeren** met dezelfde waarden.

## Hoe lang worden uitvoeringen bewaard?

In OneUptime Cloud worden uitvoeringen **30 dagen** bewaard en daarna verwijderd — daarom zeggen beide lijsten met uitvoeringen dat ze de laatste 30 dagen beslaan. Een zelf gehoste installatie bewaart uitvoeringen 90 dagen, of zo lang als de beheerder voor uitvoeringslogboeken instelt in het Admin Dashboard, en een uitvoering die nog gepland is, loopt of wacht, blijft bewaard, hoe oud ze ook is. Draait een workflow heel vaak en vervuilt hij je geschiedenis, zet hem dan uit of verwijder hem.

Uitvoeringen die zijn vastgelegd voordat het volgen van stappen bestond, hebben geen inhoud onder **Stappen** en tonen alleen hun **Full Log**.

## Volgende stappen

:::cards
- [Configuratie en veiligheid](/docs/workflows/configuration): Tijdslimieten, planlimieten en wat er in logboeken wordt afgeschermd.
- [Variabelen](/docs/workflows/variables): De syntaxis van de verwijzingen die je blokken gebruiken.
- [Componenten](/docs/workflows/components): Wat elk blok teruggeeft en wanneer het welke uitgang neemt.
:::
