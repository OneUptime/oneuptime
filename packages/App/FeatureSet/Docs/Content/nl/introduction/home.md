# Startpagina en sneltoetsen

Start is de eerste pagina die u in een project ziet. Ze laat in één oogopslag zien of er nu iets is dat u nodig heeft, en begeleidt een nieuw project door de eerste inrichting. Deze pagina legt uit wat Start toont, hoe u elk product, elke pagina of actie in het dashboard vindt, en de sneltoetsen die u tochten door menu's besparen.

:::cards
- [Wat Start toont](#wat-start-toont): Of er iets mis is, wat uw aandacht nodig heeft, wat het project bevat en elk product.
- [Uw weg vinden](#uw-weg-vinden): Het menu Producten en de balken boven aan elke pagina.
- [Zoeken](#zoeken-naar-een-pagina-een-instelling-of-een-actie): Elke pagina, instelling of actie vinden door de naam te typen.
- [Sneltoetsen](#sneltoetsen): Met twee toetsen naar Start, Monitoren of Incidenten.
:::

## Wat Start toont

Open **Start** in de balk bovenaan, of druk vanaf elke plek op `g` en dan `h`. Start is het overzicht van uw project, één pagina zonder zijmenu. Van boven naar beneden toont Start:

1. Een zoekvak, met **Incident melden** en **Aanmaken** ernaast.
2. Eén strook die zegt of er iets mis is, met vijf getallen die tellen wat aandacht nodig heeft.
3. **Welkom bij OneUptime 👋**, een checklist voor een nieuw project, tot die klaar is, en daarna **Meer om in te stellen** zolang er nog iets over is.
4. **Vraagt aandacht**, elk probleem dat nu openstaat, bij naam.
5. **Je project**, waaruit het project bestaat, en **Aankomend onderhoud** als er onderhoud gepland is.
6. **Verken OneUptime**, elk product, één categorie tegelijk.

Zolang de checklist **Welkom bij OneUptime 👋** van een nieuw project wordt getoond, is die heel Home: het eerste wat je ziet, is wat je eerst doet. Een open incident, of iets anders waarvoor iemand nodig is, verschijnt er nog steeds boven. Verberg de checklist, of rond hem af, en de rest van Home komt terug.

### Zoeken en aanmaken

Het zoekvak opent Zoeken, net als `Mod` + `K`: typ de naam van een pagina, monitor, incident, waarschuwing, statuspagina of bereikbaarheidsbeleid. Zie [Zoeken](#zoeken-naar-een-pagina-een-instelling-of-een-actie). **Incident melden** opent het formulier waarmee u een incident meldt. **Aanmaken** biedt **Monitor maken**, **Onderhoud plannen** en **Aankondiging aanmaken**. Elk ervan wordt alleen getoond aan wie het mag gebruiken.

### De kopregel

De strook bovenaan zegt in woorden hoe het ervoor staat. Het dringendste dat openstaat bepaalt dat, en geeft de strook haar kleur:

| Wanneer | Start zegt |
| --- | --- |
| Er staat een incident open | **Je gebruikers hebben er last van**, in rood |
| Er staat geen incident open, maar er zijn open waarschuwingen, monitoren die niet operationeel zijn of SLO's in gevaar | **Er is iets dat aandacht vraagt**, in oranje |
| Er is niets mis en er loopt onderhoud | **Er is onderhoud bezig** |
| Er draaien monitoren en er staat niets open | **Alle systemen operationeel** |
| Het project heeft nog geen monitoren | **Er wordt nog niets gemonitord** |

Ernaast staat wanneer Start het project voor het laatst heeft gelezen, en **Vernieuwen** leest het opnieuw. Start volgt ook wat het telt terwijl het verandert: wanneer een incident, waarschuwing, monitor, onderhoudsgebeurtenis of SLO wordt aangemaakt, gewijzigd of verwijderd, lopen de regel, de getallen, **Vraagt aandacht** en **Aankomend onderhoud** bij zonder te vernieuwen: binnen enkele seconden na een wijziging, en hooguit een halve minuut achter zolang er wijzigingen blijven binnenkomen. Hoeveel monitoren en SLO's het project heeft, loopt binnen vijf minuten bij, en bij de eerste meteen. Komt u na een minuut of langer terug op een tabblad met Start, dan vernieuwt Start zich vanzelf.

Zolang er nog niets wordt gemonitord, eindigt de regel met de knop **Maak je eerste monitor**, die de begeleide installatie **Weten wanneer mijn website of API plat ligt** opent, tenzij de checklist eronder die stap al aanbiedt. Alleen wie monitoren mag maken, ziet hem.

### De vijf getallen

Naast de kopregel telt elk getal iets en opent het de lijst erachter, in het product waar die bij hoort. Een getal boven nul heeft een kleur, een nul is grijs.

| Getal | Wat het telt | Opent |
| --- | --- | --- |
| **Actieve incidenten** | Incidenten die niet zijn opgelost | **Incidenten → Actieve incidenten** |
| **Actieve waarschuwingen** | Waarschuwingen die niet zijn opgelost | **Waarschuwingen → Actieve waarschuwingen** |
| **Niet-operationele monitoren** | Monitoren waarvan de status geen operationele status is. Gearchiveerde monitoren, en monitoren waarvan de bewaking uit staat, tellen niet mee. | **Monitoren → Niet operationeel** |
| **Lopend onderhoud** | Onderhoudsgebeurtenissen die nu lopen | **Gepland onderhoud → Lopende onderhoudsgebeurtenissen** |
| **SLO's in gevaar** | Ingeschakelde SLO's die in gevaar zijn of hun foutbudget hebben opgebruikt | **SLOs** |

Zolang er een SLO in gevaar is, opent **SLO's in gevaar** de lijst **SLOs**, gefilterd op die SLO's. Een project zonder monitoren ziet **Nog geen monitoren**, en een project zonder SLO's ziet **Nog geen SLO's**: een leeg project is niet hetzelfde als een gezond project. Die twee openen dan de lijsten **Monitoren** en **SLOs**, waar u er een aanmaakt.

### Start filteren op eigenaar

Als meerdere teams een project delen, beperkt de chip **Eigenaar** boven de kopregel Start tot het werk van de mensen en teams die je kiest. Het is dezelfde chip als op de lijsten van incidenten, waarschuwingen, monitoren, gepland onderhoud en SLO's, en hij werkt op dezelfde manier: wat een van hen bezit, wat geen van hen bezit, wat niemand bezit, of wat iemand bezit. Eigenaarschap is direct: de items van een team zijn de items waarvan het team eigenaar is, niet de items waarvan alleen de leden eigenaar zijn. **Ik** en **Mijn teams** staan er bovenaan, zoals in elke lijst: kies **Mijn teams** om te zien wat de teams bezitten waarvan u lid bent. Een link bewaart ze zoals ze zijn, zodat wie hem opent het zijne ziet.

Zolang Start gefilterd is, tellen de kopregel, de vijf getallen, **Vraagt aandacht** en **Aankomend onderhoud** alleen wat overeenkomt, en de regel onder de kopregel zegt dat. Ze worden nog steeds bijgewerkt als er iets verandert, ook wanneer iemand een eigenaar toevoegt aan een incident of waarschuwing, of er een verwijdert. Elk getal en **Alle tonen** openen hun lijst met dezelfde chip **Eigenaar**, zodat de lijst toont wat Start heeft geteld. Als niets wat openstaat overeenkomt, staat in de kopregel **Niets wat openstaat komt overeen met het eigenaarsfilter**. **Je project** en **Verken OneUptime** blijven het hele project tonen, net als het aantal monitoren en SLO's dat een leeg project onderscheidt van een gezond project. Beveiligingszaken, playbook-uitvoeringen, gegevensproblemen, uitzonderingen en AI-inzichten hebben geen eigenaren, dus **Vraagt aandacht** laat ze weg zolang Start gefilterd is, en **Instellen** ook. Het filter laat je nooit meer zien dan je eerst kon zien: een privé-incident blijft alleen zichtbaar voor de mensen die het mogen zien.

Het filter staat in het adres van de pagina: maak een bladwijzer van een gefilterde Start, deel hem, of open er een lijst vanuit en ga terug, en Start is nog steeds gefilterd. Start onthoudt het ook voor u: het staat er nog als u Start de volgende keer opent. **Alles wissen** toont weer het hele project. De chip wordt aangeboden aan mensen die mogen zien wie de eigenaar is van incidenten, waarschuwingen, monitoren, gepland onderhoud en SLO's. Voor alle anderen heeft Start geen chip, en een link naar een gefilterde Start toont het hele project.

### De welkomstchecklist

De eerste keer dat een Projecteigenaar of Projectbeheerder Home van een nieuw project opent, begroet de kaart hem bij zijn voornaam en vraagt **Wat wil je eerst doen?** Kies een of meer doelen, zoals **Weten wanneer mijn website of API plat ligt**, en klik op **Doorgaan**: de checklist bevat dan de stappen die die doelen nodig hebben. Terwijl je kiest, zegt hij hoeveel stappen dat zijn en hoe lang ze ongeveer duren. **Ik kijk alleen even rond** brengt je in plaats daarvan meteen naar de rest van Home en laat een regel staan om de checklist weer te tonen. Om later opnieuw te antwoorden, klik je in de checklist op **Wijzigen**. Een project dat al monitoren, telemetrie of bereikbaarheid gebruikt, krijgt de vraag niet.

Elke stap vinkt zichzelf af zodra het werkt, niet zodra er een record bestaat, en iedereen die het project inricht ziet dezelfde lijst, op elk apparaat:

| Stap | Klaar wanneer | Opent |
| --- | --- | --- |
| **Importeer uit je huidige tool** | Een import uit een andere tool is afgerond. | **Importeren uit een andere tool** |
| **Maak je eerste monitor** | De eerste controle komt binnen. | De begeleide installatie **Weten wanneer mijn website of API plat ligt**, of de lijst **Monitoren** voor wie geen monitoren mag maken. |
| **Verbind een server of cluster** | De eerste metrics komen binnen. | De begeleide installatie **Verbind je servers, Kubernetes of cloud** |
| **Stuur je eerste logs, metrics of traces** | De eerste logs, metrics, traces, uitzonderingen of profielen van het project komen binnen. | De begeleide installatie **Logboeken, metrieken en traces versturen en daarna waarschuwingen ontvangen** |
| **Stel een bereikbaarheidsbeleid in** | Een testoproep wordt bevestigd, een oproep bereikt iemand, of een bereikbaarheidsregel of een monitor voert een beleid uit dat iemand kan bereiken. | De begeleide installatie **De juiste persoon oproepen als er iets kapotgaat** |
| **Publiceer een statuspagina** | Een statuspagina toont een monitor. | De begeleide installatie **Publiceer een statuspagina**, of de lijst **Statuspagina's** voor wie geen statuspagina's mag maken. |
| **Nodig je team uit** | Iemand accepteert je uitnodiging. | **Gebruikers** |

De stap die je eerst doet, is gemarkeerd met **Volgende stap**. In het Free-abonnement van OneUptime Cloud, met één persoon, zegt **Nodig je team uit** dat het het Growth-abonnement nodig heeft, en opent het **Facturering**. Op een zelfgehoste server die nog niet is ingericht, zien de beheerders in plaats daarvan de eigen kaart van de server boven de checklist, met **Instellen afronden**, dat het beheerdashboard opent.

Elke stap zegt hoe lang hij ongeveer duurt, de checklist hoeveel tijd er ongeveer over is, en de volgende stap heeft een eigen knop **Starten**.

Een stap waarvan het record bestaat maar nog niet werkt, zegt eronder waarom, in de woorden van **Inrichtingsstatus**: een statuspagina die geen monitor toont, een monitor die door niets wordt gecontroleerd, een bereikbaarheidsbeleid dat door niets wordt uitgevoerd of dat niemand bereikt, een uitnodiging die niemand heeft geaccepteerd. De stap opent dan de pagina die het oplost, en als het de volgende stap is, noemt de knop de oplossing, zoals **Monitoren toevoegen**.

Zodra **Stel een bereikbaarheidsbeleid in** is afgevinkt, en zolang alleen e-mail je kan oproepen, blijft **Opgeroepen worden via SMS of telefoontje** eronder staan: het opent de begeleide installatie **De juiste persoon oproepen als er iets kapotgaat**, om je telefoon of de mobiele app toe te voegen. Alleen wie bereikbaarheidsbeleid mag maken, ziet het.

Een begeleide installatie doet het hele werk op één pagina, stap voor stap, en eindigt met wat ze heeft ingesteld en wat je daarna doet. Zoek later op de naam om er een opnieuw te openen.

Naast haar stappen somt een begeleide installatie op wat ze instelt, afgevinkt terwijl je vordert, en zegt ze hoe lang ze ongeveer duurt.

Onder de stappen opent een regel **Hoe OneUptime werkt**: alles wat OneUptime doet, en hoe het in elkaar grijpt.

```mermaid title="Wanneer de welkomstchecklist verschijnt"
flowchart TB
    open["Home opent"] --> answered{"Doelen gekozen<br/>of overgeslagen?"}
    answered -->|"Nee"| question["Wat wil je<br/>eerst doen?"]
    answered -->|"Ja"| hidden{"Door jou<br/>verborgen?"}
    hidden -->|"Ja"| line["Een regel om hem<br/>weer te tonen"]
    hidden -->|"Nee"| done{"Alle stappen<br/>klaar?"}
    done -->|"Ja"| gone["Meer om in te stellen,<br/>zolang er iets over is"]
    done -->|"Nee"| shown["De checklist, met<br/>de resterende stappen"]
```

De checklist verdwijnt voor iedereen zodra elke stap klaar is. Om hem eerder te verbergen, klik je op **Verbergen**: hij is dan alleen voor jou verborgen, op elk apparaat, en er blijft een regel met **Tonen** en **Hoe OneUptime werkt**. Wie als lid in het project is uitgenodigd, ziet de checklist niet. **Hoe OneUptime werkt** blijft in elk project één klik verwijderd: open het via **Hulp** of met de knop naast **Verken OneUptime**.

Is de checklist klaar, dan neemt **Meer om in te stellen** zijn plaats in onder de kop, als een kaart tussen de andere: de basisstappen die je doelen niet meebrachten, zoals een statuspagina en je team, elk tot hij werkt, met **Opgeroepen worden via SMS of telefoontje** voorop zolang alleen e-mail je kan oproepen. Met **Verbergen** verberg je hem voor jezelf, zonder dat er een regel achterblijft.

**Hoe OneUptime werkt** opent op **Hoe het in elkaar grijpt**: de vier stappen die een probleem doorloopt, **Detecteren**, **Reageren**, **Communiceren** en **Verbeteren**, elk met de producten die die stap doen. Daarna volgen de categorieën van het menu **Producten**, elk met zijn producten en waarvoor elk dient: kies er een, of ga naar de volgende met de pijltjestoetsen of **Volgende**. Klik op een product om het te openen. Producten die je project verbergt, staan er niet in.

### Vraagt aandacht

**Vraagt aandacht** toont bij naam wat de getallen tellen: de open incidenten, de open waarschuwingen, de monitoren die niet operationeel zijn, de SLO's in gevaar en het lopende onderhoud, het dringendste eerst. Voor de producten die je project gebruikt, toont het ook de openstaande beveiligingszaken, de playbook-uitvoeringen die op goedkeuring wachten, de openstaande problemen met gegevensbeveiliging en Data Observability, de onopgeloste uitzonderingen en de nieuwe AI-inzichten. Elke rij toont de ernst of status, zegt wanneer een incident of waarschuwing begon en wanneer het onderhoud eindigt, en opent het item. Van elke soort staan er hooguit vijf, met **Alle tonen** voor de rest, dat dezelfde lijst opent als het getal ervan. Als er niets openstaat, staat er **Niets vraagt je aandacht**.

Bij de incidenten en waarschuwingen staat wat nog niemand heeft bevestigd vooraan, vetgedrukt, zoals ongelezen mail. Zodra iemand het oppakt, wordt de rij rustig. De rijen van incidenten, waarschuwingen, monitoren, SLO's en onderhoud zeggen ook van wie ze zijn, of **Geen eigenaar**. **Van u** markeert waar u naar moet kijken: u of een van uw teams is eigenaar, u hebt er een rol in, of u hebt dienst voor een bereikbaarheidsbeleid dat ervoor oproept.

### Inrichtingsstatus

Als iets in de inrichting van het project zou verhinderen dat mensen een melding krijgen, eindigt **Vraagt aandacht** met **Instellen**: hoeveel dingen een blik nodig hebben. Die regel opent **Inrichtingsstatus**, dat begint met één regel in de kleur van de ernstigste bevinding: hoeveel problemen zouden voorkomen dat mensen worden gewaarschuwd, hoeveel punten het oplossen waard zijn, of **Niets op te lossen**. Daaronder toont de pagina wat er verkeerd is ingericht, het ergste eerst, onder **Oproepen komen niet aan**, **Het oplossen waard** en **Suggesties**: een monitor die niemand oproept, een bereikbaarheidsbeleid dat door niets wordt uitgevoerd, iemand die niet kan worden opgeroepen, sms uitgeschakeld, een bereikbaarheidsrooster zonder iemand van dienst, een statuspagina die geen monitor toont, een aangepast domein waarvan het SSL-certificaat niet kon worden uitgegeven, een ingestiesleutel waarmee nooit gegevens zijn binnengekomen. Elke bevinding zegt in één zin wat er mis is, met de namen van je monitoren, beleidsregels en mensen vetgedrukt, de monitoren of beleidsregels die ze raakt na **Betreft**, en er direct onder de knop die de oplossing opent. Twee los je daar meteen op, nadat een venster precies heeft gezegd wat er verandert: **SMS inschakelen** (of telefoonoproepen, WhatsApp of Telegram), voor wie het mag aanzetten, en **Bereikbaarheidsregel aanmaken**, die het bereikbaarheidsbeleid dat je kiest oproept voor een monitor die niemand opriep. De bevindingen van een monitor zijn de onderbrekingen die zijn kaart **Als dit uitvalt** noemt, en een bereikbaarheidsbeleid dat door niets wordt uitgevoerd, of een aangepast domein dat zijn statuspagina niet opent, zegt het ook bovenaan de eigen pagina van het beleid of de statuspagina. Elke eigenaar die de e-mail bij het aanmaken volgens de kaart nooit bereikt, is ook een bevinding die het oplossen waard is, met dezelfde pagina om het op te lossen. De eigen Twilio-configuratie of mailserver van een project waarvan de berichten mislukken, is een bevinding dat oproepen niet aankomen, met sinds wanneer ze mislukt en, voor Projecteigenaren en Projectbeheerders, wat Twilio of de mailserver zei onder **Details**: **Twilio-configuratie openen** of **Aangepaste SMTP-configuraties openen** opent de tabel ervan. Een Slack- of Microsoft Teams-verbinding die de berichten van OneUptime weigert, zoals een app die uit Slack is verwijderd, is een bevinding dat oproepen niet aankomen, en een meldingsregel waarvan het kanaal de berichten weigert, zoals een gearchiveerd kanaal, is het oplossen waard: elk zegt sinds wanneer en, voor wie de verbinding of de regel mag lezen, wat Slack of Microsoft Teams zei onder **Details**. **Opnieuw verbinden** opent de pagina van de werkruimte, en **Meldingsregels openen** de meldingsregels van het project. Een host, Kubernetes-cluster of Docker-host die gegevens naar OneUptime stuurt terwijl geen monitor erop waarschuwt, is een eigen suggestie: **Monitoren toevoegen** opent zijn **Aanbevelingen**, waar de aanbevolen monitoren voor hem worden aangemaakt, of in één keer voor alle van zijn soort. Een bevinding die je team bewust zo laat, kun je met een reden voor iedereen negeren en terugzetten vanuit **Genegeerd**. Zoeken vindt de pagina als **Inrichtingsstatus**, en AI vragen beantwoordt "is mijn inrichting in orde?" op basis ervan.

### Je project

**Je project** telt de **Monitoren**, **Statuspagina's**, **Bereikbaarheidsbeleid**, **SLOs**, **Services**, **Dashboards** en **Workflows** van het project, zonder de gearchiveerde. Elke rij opent de bijbehorende lijst. Een soort waarvan het project er nog geen heeft, toont **Instellen** in plaats van een getal.

**Aankomend onderhoud** toont de volgende drie geplande onderhoudsvensters, het eerstvolgende eerst. Het ontbreekt als er niets gepland is.

### Verken OneUptime

**Verken OneUptime** toont de producten van het menu **Producten** één categorie tegelijk, te beginnen met de essenties. Elk product zegt waarvoor het dient en opent als u erop klikt. De producten die uw project verbergt, staan onder het laatste tabblad, **Meer producten**, met een opmerking dat ze blijven werken.

## Uw weg vinden

Alles in OneUptime staat onder **Producten** in de bovenste balk. Het menu toont zijn groepen als de rijen van één lijst, en opent altijd met de eerste ervan, de essenties, uitgeklapt: Monitoren, Incidenten, Waarschuwingen, Bereikbaarheid, Statuspagina's, Gepland onderhoud en SLOs. Elke andere groep (Observability, Beveiliging, AI & code, Bronnen, Infrastructuur, Cloud, Dashboards & automatisering en Instellingen) is ingeklapt tot een rij van dezelfde lijst. Elke rij noemt de producten van de groep en zegt hoeveel het er zijn. Klik op een rij om hem uit of in te klappen, of ga er met de pijltjestoetsen naartoe en druk op **Enter**.

- **Zoeken vindt alles.** Typ in het zoekvak van het menu om elk product te vinden op naam, op wat het doet, of op een bekend woord zoals `k8s` of `RUM`. Zoeken kijkt ook in de ingeklapte groepen.
- **U begint waar u bent.** De groep van de pagina waarop u bent, klapt vanzelf uit, en de producten die u onlangs hebt geopend, staan bovenaan.
- **Uw keuzes blijven.** Het menu onthoudt in uw browser welke van de andere groepen u hebt uit- of ingeklapt. De essenties zijn elke keer dat u het menu opent weer uitgeklapt, ook als u ze had ingeklapt.
- **Op een telefoon** toont de menuknop de producten op dezelfde manier: de essenties uitgeklapt bovenaan, en elke andere groep als één rij die met een tik opent.
- **Producten die het project niet gebruikt.** Een Projecteigenaar of Projectbeheerder kan ze verbergen onder **Projectinstellingen → Basis → Producten**. Een verborgen product verhuist naar **Meer producten**, de laatste rij van het menu: Zoeken vindt het nog steeds, de pagina's blijven werken en de gegevens blijven binnenkomen. Zodra er een gegevens ontvangt, meldt Start dat aan wie het weer kan tonen.
- **Vastzetten.** Houd een product in de bovenbalk, naast **Start** en **Producten**: druk op de punaise op zijn kaart in het menu, of op **Vastzetten** naast de titel van zijn pagina. U kunt er vijf vastzetten, en ze volgen u in elke browser. Op een telefoon staan uw vastgezette producten bovenaan in het menu.
- **Wat in gebruik is.** In elke groep behalve de essenties en de instellingen staan de producten die uw project gebruikt vooraan, en een product dat u nog niet hebt ingesteld zegt **Niet ingesteld**. In OneUptime Cloud noemt een product dat uw abonnement niet bevat het abonnement dat het wel bevat.

### De balken bovenaan

Twee balken lopen bovenaan over elke pagina.

| Waar | Wat er staat |
| --- | --- |
| Linksboven | De projectkiezer: naar een ander van uw projecten wisselen, of een nieuw aanmaken. |
| Rechtsboven | **Zoeken** en **AI vragen**, **Dienst** zolang u dienst hebt, de meldingenbel met [wat op u wacht](#wat-de-bel-telt), **Hulp**, en uw foto, die het menu van uw [account](/docs/introduction/your-account) opent. |
| Daaronder | **Start** en **Producten** links, **Gebruikersinstellingen** rechts: hoe OneUptime u in dit project bereikt. |

**Hulp** begint met wat u helpt leren: **Snelstart**, **Hoe OneUptime werkt**, **Woordenlijst** en deze documentatie (**Documentatie**). Daaronder staan de lijst **Sneltoetsen** en ondersteuning per e-mail en op Slack. Op een tablet of in een smal venster verdwijnt **AI vragen** om ruimte te besparen: u vindt het tussen de acties in **Zoeken**. Op een telefoon staan **Zoeken** en **Hulp** helemaal bovenaan in de lijst van de menuknop, **Hulp** direct onder **Zoeken**; de bel en uw foto blijven.

Een woord met een stippellijn eronder, zoals **Sondes** in het formulier van een nieuwe monitor, zegt wat het betekent als u ernaar wijst, er met Tab naartoe gaat of erop tikt. Met **Lees meer** opent u het woord in de [Woordenlijst](/docs/introduction/glossary).

### Wat de bel telt

De bel telt de incidenten, waarschuwingen en episodes die nog niemand heeft bevestigd, in elk project waar u lid van bent, en houdt die van u apart van die van alle anderen.

| Op de bel | Wat het betekent |
| --- | --- |
| Een rood getal | Zoveel wachten er op u: u of een van uw teams is eigenaar ervan of van de episode waar ze in zitten, u hebt er een [incidentrol](/docs/incidents/settings#incidentrollen) in, of u hebt dienst in een bereikbaarheidsbeleid dat ze oproepen. Een die van niemand is en niemand oproept, wacht op iedereen en zit dus ook in uw getal. |
| Een stip | Er wacht niets op u, maar anderen hebben iets te bevestigen, of er staat iets open in een product dat u gebruikt. |
| Niets | Er is niets meer te bevestigen. |

Klik op de bel om te zien wat er achter het getal zit: **Wacht op u**, en daaronder **Wacht op anderen**. Elke regel opent de lijst met precies wat die telde, over al uw projecten: **Actieve incidenten**, **Actieve waarschuwingen** of de lijst van hun episodes. Daar liggen **Alle**, **Niet bevestigd**, **Wacht op u** en **Wacht op anderen** één klik uit elkaar. Wat iemand bevestigt, verdwijnt binnen enkele seconden uit de bel en blijft op zijn lijst staan tot het is opgelost.

In de bel staan ook uw openstaande uitnodigingen en, onder **In dit project**, wat openstaat in de producten die u gebruikt, zoals onopgeloste uitzonderingen. Niets daarvan zit in het rode getal.

### Pagina's en lijsten

Boven de titel van elke pagina toont een pad zoals *Project › Docker › Instellingen › Eigenaarsregels* waar de pagina staat. Elke stap vóór de laatste opent zijn pagina.

- **Lijsten houden zichzelf bij.** Wanneer ergens een incident, waarschuwing, monitor of onderhoudsgebeurtenis wordt aangemaakt, gewijzigd of verwijderd, tonen de lijsten met incidenten, waarschuwingen, episodes, monitoren en onderhoudsgebeurtenissen dat binnen enkele seconden, zonder te vernieuwen, en de aantallen ernaast in de zijmenu's ook. De aantallen van de bel, en de lijsten **Actieve incidenten**, **Actieve waarschuwingen**, **Actieve incidentepisodes** en **Actieve waarschuwingsepisodes**, volgen elk project waar u lid van bent, niet alleen het project dat open is. Terwijl u op een lijst midden in iets zit, zoals aangevinkte rijen of een open dialoogvenster, wacht de lijst en haalt ze alles in zodra u klaar bent.
- **Op een telefoon klappen de filterchips weg** achter **Filter**, zodat de lijst hoger begint. De chips die u hebt ingesteld blijven in beeld, met **Alles wissen**. Druk op **Filter** om alle chips te zien, en nogmaals om ze weer in te klappen.
- **Lijsten onthouden uw filters.** Start en de lijsten met incidenten, waarschuwingen, hun episodes, monitoren, bereikbaarheidsbeleid, bereikbaarheidsroosters en beleid voor inkomende gesprekken openen met de filters die u er het laatst op hebt gezet, in elk project de eigen. De chips tonen wat er is ingesteld, en **Alles wissen** wist het ook voor de volgende keer. Een link die eigen filters instelt, toont die en laat de uwe zoals ze waren. Ze blijven in deze browser tot u zich afmeldt. Een zoekopdracht wordt niet onthouden.
- **Ik** en **Mijn teams** staan bovenaan in het filter **Eigenaar** van elke lijst met eigenaren, zoals incidenten, waarschuwingen, monitoren en bereikbaarheidsbeleid: **Ik** vindt wat u bezit, en **Mijn teams** wat de teams bezitten waarvan u lid bent. Een link of een opgeslagen weergave bewaart ze zoals ze zijn, zodat wie hem opent het zijne ziet, en **Mijn teams** volgt u als u bij teams komt en ze verlaat. Zolang u in geen enkel team zit, wordt **Mijn teams** niet aangeboden.
- Het item **Kolommen** in het menu **⋯** van een lijst kiest welke kolommen de lijst toont en in welke volgorde, en bewaart ze voor u in deze browser. Een Projecteigenaar of Projectbeheerder kan daar ook **Deze kolommen aan iedereen in dit project tonen** aanvinken: wie voor die lijst geen eigen kolommen heeft gekozen, ziet dan deze, en **Terugzetten naar projectstandaard** zet uw eigen kolommen weer op deze terug.
- Het item **Compacte rijen** in hetzelfde menu tekent de rijen van elke lijst lager, zodat een lange lijst er ongeveer een vijfde meer toont. De keuze blijft bewaard in deze browser.
- **Aangemaakt door** en **Aangemaakt** zeggen wie elk item van een lijst heeft aangemaakt, en wanneer. Het zijn twee extra kolommen onder **Kolommen**, uit totdat u ze aanzet, in elke lijst van dingen die mensen aanmaken, zoals monitoren, statuspagina's en workflows. **Aangemaakt door** noemt de persoon, de API-sleutel of de workflow, of **OneUptime** voor wat het zelf heeft toegevoegd. Een lijst met een knop **Filter** filtert ook op **Aangemaakt door**, zelfs op iemand die het project heeft verlaten.
- **Op een telefoon, of in een kaart die te smal is voor haar rijen, wordt een lijst als kaarten getoond, één per rij.** De band erboven zegt in welke volgorde ze staan, zoals **Gesorteerd op Naam**: druk erop om de kolom te kiezen waarop gesorteerd wordt, en **Oplopend** of **Aflopend**.
- **De pagina's van een incident beginnen met zijn nummer.** De kop, zijn stap in het pad en het browsertabblad tonen `INC-42 Checkout is down`, net als de dialoogvensters die het noemen, zodat incidenten met dezelfde titel uit elkaar te houden zijn. Waarschuwingen, onderhoudsgebeurtenissen en episodes doen hetzelfde.

## Zoeken naar een pagina, een instelling of een actie

Druk op **Cmd+K** (Mac) of **Ctrl+K** (Windows en Linux), of klik op het zoekpictogram in de bovenste balk, en begin te typen. Zoeken vindt:

- **Elke pagina in de menu's**, onder de naam die het menu haar geeft: API-sleutels, Project verwijderen, Bereikbaarheidsroosters, Ernst van incident, uw eigen Meldingsmethoden. Elk resultaat zegt waar het staat, zoals *Projectinstellingen › Geavanceerd*, zodat pagina's met dezelfde naam (Aangepaste velden bij Incidenten, Waarschuwingen en Monitoren) makkelijk uit elkaar te houden zijn.
- **De instellingen op een pagina**, onder de naam die hun kaart of schakelaar toont: *SSO vereisen om aan te melden* vindt SSO, en *Aangepaste SMTP-configuraties* vindt Meldingskanalen. Typ de naam in het Engels of in uw eigen taal.
- **Acties**, naar wat u wilt doen: Incident melden, Monitor maken of Delete Project, dat de Gevarenzone opent. Statuspagina maken, Bereikbaarheidsbeleid aanmaken, Bereikbaarheidsrooster maken, Dashboard aanmaken, Workflow maken en Gebruiker uitnodigen openen het formulier op hun lijst. Een actie die iets verandert, wordt alleen aangeboden aan wie die mag uitvoeren.
- **Uw monitoren, incidenten, waarschuwingen, statuspagina's en bereikbaarheidsbeleid**, op naam, en incidenten en waarschuwingen ook op nummer, zoals `INC-42`. Elk resultaat van een incident of waarschuwing begint met zijn nummer, zodat twee met dezelfde titel uit elkaar te houden zijn.
- **De mensen in uw project**, op naam of e-mail, onder Gebruikers: elk opent de pagina van die persoon. U vindt de mensen die de pagina Gebruikers u toont.
- **De eigen pagina's van een record**: op een statuspagina opent *sso* de pagina Single Sign-On ervan. Elders voegt u de naam van het record of de soort toe: *status page sso*, of *acme subscribers* voor de abonnees van een statuspagina met de naam Acme. Alleen records die u mag zien worden aangeboden, en een hernoemde pagina wordt nog gevonden onder de oude naam, zoals *advanced settings*.
- **De documentatie**, in een groep *Documentatie* onder al het andere: de pagina's en secties waarvan de woorden overeenkomen met wat u typt, in uw taal, ook met een typfout. Elke opent in een nieuw tabblad, zodat u uw plek houdt.

Zoeken leest wat u typt zoals u het bedoelt:

- Hoofdletters, accenten, spaties en koppeltekens maken niet uit: *on-call*, *on call* en *oncall* vinden dezelfde pagina's, en woorden mogen in elke volgorde staan.
- Het kent voor veel pagina's andere woorden, in het Engels: *pager* of *escalation* voor Bereikbaarheidsbeleid, *rota* voor Bereikbaarheidsroosters, *2fa* voor tweefactorauthenticatie, *remove project* voor Project verwijderen.
- Voeg de naam van het product toe om een zoekopdracht te verfijnen: *incident custom fields* vindt de pagina Aangepaste velden van Incidenten.
- Een kleine tikfout, zoals *incidnet*, vindt nog steeds wat u bedoelde als niets exact overeenkomt.

Met een leeg zoekvak toont Zoeken de pagina's die u onlangs hebt geopend, de acties en de producten.

## Sneltoetsen

Druk overal in het dashboard op `?` om alle sneltoetsen te zien, of open **Hulp** en kies **Sneltoetsen**. Op een Mac is `Mod` de Command-toets; op Windows en Linux is het Ctrl.

| Toetsen | Wat ze doen |
| --- | --- |
| `Mod` + `K` | Het opdrachtpalet openen: zoeken naar elke pagina, instelling of actie. |
| `Mod` + `I` | De AI een vraag stellen over waar u naar kijkt. |
| `/` | De lijst op deze pagina doorzoeken. |
| `?` | De sneltoetsen tonen. |
| `Esc` | Een dialoogvenster of paneel sluiten. |

### Naar een product gaan

Druk op `g` en dan op een letter om direct naar een product te gaan. Druk de letter binnen 1,5 seconde na `g`.

| Toetsen | Gaat naar |
| --- | --- |
| `g` dan `h` | Start |
| `g` dan `m` | Monitoren |
| `g` dan `i` | Incidenten |
| `g` dan `a` | Waarschuwingen |
| `g` dan `o` | Bereikbaarheid |
| `g` dan `s` | Statuspagina's |
| `g` dan `e` | Gepland onderhoud |
| `g` dan `d` | Dashboards |
| `g` dan `l` | Logboeken |
| `g` dan `t` | Traces |
| `g` dan `p` | Projectinstellingen |

De sneltoetsen zitten u niet in de weg. `?`, `/` en `g` doen niets terwijl u in een veld typt, en zolang een dialoogvenster open is, navigeert niets weg, dus een verdwaalde toets kan u geen half ingevuld formulier kosten. Elk ander product is met `Mod` + `K` één zoekopdracht verwijderd.

### Op een incident, een waarschuwing of een episode

Deze toetsen werken op de pagina van een incident, een waarschuwing of een van hun episodes. Ze doen hetzelfde als de knoppen in de kop en vragen om bevestiging voordat ze iets wijzigen.

| Toetsen | Wat ze doen |
| --- | --- |
| `a` | Bevestigen. |
| `n` | Naar de volgende status zetten. |
| `r` | Oplossen. |
| `u` | Een update plaatsen. |

## Volgende stappen

:::cards
- [Snelstart](/docs/introduction/quickstart): De welkomstchecklist stap voor stap doorlopen.
- [Uw account](/docs/introduction/your-account): Uw profiel, de beveiliging van uw aanmelding, taal en thema.
- [AI vragen](/docs/ai/ask-ai): Wat Ask AI voor u kan beantwoorden en doen.
- [Kernbegrippen](/docs/introduction/core-concepts): Wat monitoren, incidenten, waarschuwingen en bereikbaarheid zijn.
:::
