# Code

Code is waar je OneUptime AI vraagt om in je repository's te werken, zoals je een codeeragent zou vragen: een bug oplossen, tests schrijven, de code uitleggen, een wijziging maken. Code opent op het vak waarin je vraagt, met de repository en de branch daarin gekozen en alle taken eronder; de pagina van een taak is een gesprek waarin je kunt antwoorden. OneUptime start ook zelf taken, vanuit uitzonderingen, traces en onderzoeken. Een [Runner](/docs/runbooks/agents) kloont de repository, schrijft de wijziging op een nieuwe branch, bouwt en test die, en opent een pull request. Een mens beoordeelt en merget elke pull request: de Runner kan branches pushen en pull requests openen, meer niet.

:::cards
- [AI vragen in een repository](#ai-vragen-in-een-repository): Een verzoek in je eigen woorden, met de context die het nodig heeft.
- [Het gesprek van een taak](#het-gesprek-van-een-taak): Wat AI deed, wat het wijzigde, en jouw antwoord.
- [Hoe een herstelrun verloopt](#hoe-een-herstelrun-verloopt): Van een klik tot een pull request, stap voor stap.
- [Waar hersteltaken starten](#waar-hersteltaken-starten): De taken die OneUptime start, en wat elke pull request doet.
- [Productietelemetrie in een herstel](#productietelemetrie-in-een-herstel): Wat een herstel uit productie leest terwijl het de wijziging schrijft.
- [Productiebeoordeling van pull requests](#productiebeoordeling-van-pull-requests): Wat productie zegt over de code die elke pull request wijzigt.
- [Een repository verbinden](#een-repository-verbinden): GitHub, GitLab, Forgejo of Gitea, of elke Git-server.
- [Voordat je begint](#voordat-je-begint): Een model, een gekoppelde repository en een Runner.
- [Als een herstel mislukt](#als-een-herstel-mislukt): Wat er gebeurt met een run die een fout geeft, vastloopt of wacht.
:::

> [!TIP]
> Je kunt dit ook vanuit GitHub starten. Noem de OneUptime GitHub App in een issue of een pull request en hij implementeert, herziet of beoordeelt ter plekke: zie [GitHub App](/docs/ai/github-app). Het is dezelfde agent, dezelfde Runner en dezelfde limieten; alleen de trigger verschilt.

## AI vragen in een repository

:::steps
### Open Code

Open **Producten → Code**. Code opent op **Wat moet AI doen?**: het vak waarin je vraagt, met alle taken eronder, de nieuwste eerst; filter ze op hoe ze ervoor staan, elk filter met zijn aantal, of zoek ze op titel of nummer. Is er nog geen repository, dan biedt Code in plaats daarvan **GitHub verbinden** aan, met GitLab, Forgejo of Gitea en elke Git-server eronder (zie [Een repository verbinden](#een-repository-verbinden)). **Repository's**, in het zijmenu, toont de repository's waarin AI kan werken, en bundelt onder **Niet verbonden** de repository's die OneUptime niet meer bereikt. De pagina van elke repository heeft hetzelfde vak voor die repository. Op beide pagina's vink je mislukte of gestopte taken aan, in de repository's waar je AI iets mag vragen, om ze allemaal opnieuw te proberen met **Selectie opnieuw proberen**; een taak die niet opnieuw geprobeerd kan worden, zegt waarom.

### Kies de repository en de branch

Het vak begint bij de repository die je het laatst koos. Kies een andere in de onderste rij ervan en, ernaast, de branch waarvan de taak uitgaat: de hoofdbranch van de repository, gemarkeerd als **Standaard**, totdat je een andere kiest. AI maakt zijn branch vanaf de branch die je kiest en opent zijn pull request daarnaartoe.

### Zeg wat je wilt

Schrijf de wijziging, de bug of de vraag in je eigen woorden. Zolang er nog niets gevraagd is, stelt Code er onder **Probeer te vragen** een paar voor.

### Voeg context toe

Klik op **Context toevoegen** om AI te geven wat het nodig heeft: een bestand of map van de repository, een notitie, een koppeling of een record van het project. OneUptime leest elk record wanneer je het verzoek verstuurt, met jouw rechten, en bewaart wat AI kreeg.

### Start de taak

Klik op **Taak starten** of druk op Enter. De pagina van de taak opent, en het werk van AI verschijnt daar terwijl het gebeurt.
:::

| Context | Wat AI krijgt |
| --- | --- |
| **Bestand of map** | Een pad in de repository, dat AI als eerste leest. |
| **Notitie** | Tekst die je plakt: een fout, een specificatie, een logregel. |
| **Koppeling** | Een webadres, als referentie. |
| **Incident** of **Waarschuwing** | De status, de beschrijving en de hoofdoorzaak, zoals die zijn wanneer je het verzoek verstuurt. |
| **Uitzondering** | Het bericht en de stack trace. |
| **Monitor** | Het type, de status en de beschrijving. |
| **Trace** | De spans: hun namen, tijden en fouten. |
| **Logboeken** | De nieuwste 20 logregels die je zoekterm bevatten, uit het afgelopen uur, de afgelopen dag of de afgelopen week. |
| **Prestatieprofiel** | Waar de tijd van een functie heen gaat in de profielen van haar service: wie haar aanroept, wat ze aanroept en haar heetste regels. |

Een verzoek bevat hooguit 10 stukken context. Tokens, sleutels, wachtwoorden, e-mailadressen, telefoonnummers en socialezekerheidsnummers in wat OneUptime leest, worden afgeschermd voordat AI ze ziet, zoals overal waar OneUptime AI je gegevens leest.

## Het gesprek van een taak

De pagina van een taak is een gesprek: wat er gevraagd is en de toegevoegde context, dan de beurt van AI – de stappen die het zet terwijl het ze zet (de bestanden die het las en bewerkte, waarnaar het zocht, de opdrachten die het uitvoerde), zijn antwoord, de bestanden die het wijzigde met hun diff, en de pull request. Bovenaan de pagina staat waar de taak werkt (de repository en de branch waarvan die uitging), hoeveel bestanden en regels die wijzigde, hoe lang AI eraan heeft gewerkt, met een knop naar de pull request, en hoe de taak ervoor staat:

| Status | Wat het betekent |
| --- | --- |
| **In de wachtrij** | Hij wacht tot een Runner hem oppakt. |
| **Nieuwe poging** | Een beurt die AI vanzelf opnieuw probeert, zegt welke poging de volgende is en wanneer; **Nu opnieuw proberen** start hem meteen. |
| **Bezig…** | AI is ermee bezig. **Stoppen** stopt hem; wat AI al pushte, blijft op de branch. |
| **Wacht op u** | AI heeft een vraag gesteld. Beantwoord die in het vak hieronder. |
| **Klaar** | AI is klaar: zijn antwoord, en de pull request als het code wijzigde. |
| **Mislukt** | De beurt kon niet worden afgerond, en zegt waarom, en na hoeveel pogingen als AI hem vanzelf opnieuw probeerde. **Opnieuw proberen** vraagt hetzelfde nog eens. Een herstel dat OneUptime startte, wordt opnieuw gevraagd met waar het van uitging, tenzij het misschien al een branch heeft gepusht of een pull request heeft geopend: dan zegt de beurt dat in plaats daarvan. |
| **Gestopt** | Iemand heeft hem gestopt. **Opnieuw proberen** vraagt hetzelfde nog eens. |

Om verder te gaan, schrijf je in het vak onderaan, dat in beeld blijft terwijl het gesprek scrolt: antwoord AI, voeg context toe of vraag om wijzigingen. Elk antwoord is de volgende beurt van dezelfde taak: die werkt op dezelfde branch en pusht naar dezelfde pull request zolang die open is. Een taak doet één beurt tegelijk, dus het vak wacht terwijl AI werkt. Het **Logboek** van elke beurt is het letterlijke verslag van wat die deed. Bij een taak met meer dan één beurt wisselt een keuzelijst boven aan de pagina **Logboek** tussen de beurten. Een taak met meer dan 200 beurten toont de eerste beurt en de nieuwste 199, met daartussen een lijn die zegt hoeveel eerdere beurten niet worden getoond. Bovenaan de pagina telt elke beurt nog steeds mee. **Eerdere beurten tonen**, onder die lijn, toont de 50 beurten vóór de getoonde, elke keer dat je erop drukt, en de keuzelijst op de pagina **Logboek** toont ze ook. Een taak opent bovenaan; zolang de nieuwste beurt niet in beeld is, brengt **Naar nieuwste** boven het vak je erheen.

Wie een repository kan lezen, leest zijn taken. AI iets vragen, antwoorden en een taak stoppen vereisen het recht om de repository te bewerken, en dat geldt ook voor de diff van een wijziging bekijken: alle anderen zien welke bestanden er veranderd zijn. De taken die OneUptime zelf start (hieronder) staan ook in hun repository, als gesprekken waarin je kunt antwoorden.

Een taak over een privé-incident of -waarschuwing, gestart vanuit het onderzoek ervan of vanuit een van de correcties ervan, wordt met de antwoorden en de pull request alleen gelezen door wie het record mag lezen, en zodra het record is verwijderd, alleen door Projecteigenaren en Projectbeheerders. Een taak over een uitzondering, een AI-inzicht of de logboeken, traces of prestaties van een service wordt gelezen door wie de service of andere resource mag lezen waar het om gaat, en zodra de uitzondering of het inzicht is verwijderd, alleen door Projecteigenaren en Projectbeheerders. Hetzelfde geldt voor een taak waarvan het verzoek of de antwoorden een uitzondering, een monitor of de logboeken of een prestatieprofiel van een service bevatten. Wat OneUptime AI later doet aan de pull request van een van deze taken, zoals een review of een herziening, wordt door dezelfde mensen gelezen. Voor alle anderen laten de lijsten, filters, zoekopdrachten en tellingen van de repository haar weg. Zie [Privé-incidenten, -waarschuwingen en -episodes](/docs/permissions/index#privé-incidenten-waarschuwingen-en-episodes).

Dat geldt ook voor een taak die een privé-incident of -waarschuwing bevat: een die ermee als context werd gevraagd, een waaraan een antwoord het toevoegde en de taak van een actiepunt uit een postmortem. Een taak die er meerdere bevat, wordt alleen gelezen door wie ze allemaal mag lezen. Het dialoogvenster dat een incident of een waarschuwing aan een verzoek toevoegt, zegt dat.

## Hoe een herstelrun verloopt

```mermaid title="Van een klik tot een pull request"
flowchart TB
    S["Een verzoek, een<br/>knop of een trigger"] --> Q["Een hersteltaak<br/>komt in de wachtrij"]
    Q --> R["De Runner van de<br/>repository pakt<br/>de taak op"]
    R --> C["Hij kloont de repository<br/>en maakt een branch"]
    C --> A["De code-agent<br/>schrijft de wijziging"]
    A -->|"op je eigen Runner"| V["Hij bouwt en test<br/>de wijziging zoals<br/>AGENTS.md zegt"]
    V -->|"een fout"| A
    V --> P["Commit, push en<br/>een pull request<br/>openen"]
    A -->|"op de globale Runner"| P
    P --> H["Een mens beoordeelt<br/>en merget de pull request"]
```

1. Je klikt op **Taak starten** in Code, of op **Oplossen met AI** bij een onopgeloste uitzondering, of een andere knop of trigger start een taak (zie [Waar hersteltaken starten](#waar-hersteltaken-starten)).
2. De taak komt in de wachtrij van zijn repository, en de Runner waarop de repository werkt pakt hem op: de Runner die hij kiest, anders de standaard-Runner van het project, anders een globale Runner (zie [De Runner van de repository kiezen](#de-runner-van-de-repository-kiezen)).
3. De Runner haalt de context van de taak op. Bij een verzoek zijn dat de woorden, de toegevoegde context en het gesprek tot dan toe; bij een uitzondering het type, het bericht en de stack trace.
4. Hij kloont de repository naar een eigen werkruimte en maakt een branch. Een herstel van een uitzondering heet `oneuptime-fix-exception-` gevolgd door de eerste tekens van de id van de run. Een vraag gaat uit van de branch die gekozen was toen die gesteld werd, en de pull request opent daarnaartoe. Een antwoord werkt in plaats daarvan op de branch van de open pull request van de taak.
5. Een code-agent, aangedreven door de LLM-provider van je project, leest de code en schrijft de wijziging. De OneUptime-server doet de LLM-aanroepen, zodat de Runner nooit de API-sleutel van je provider heeft, en elke aanroep wordt gemeten en staat in de AI-logs. Een herstel van een uitzondering, een trage trace of een incident leest tijdens het werk ook uit productie: de uitzonderingen, traces, logs en metrieken van de services van de repository (zie [Productietelemetrie in een herstel](#productietelemetrie-in-een-herstel)).
6. Op een eigen Runner bouwt en test de code-agent zijn wijziging zoals de `AGENTS.md` van de repository zegt, voordat er iets wordt gecommit, en herstelt hij wat faalt (zie [Controle vóór de pull request](#controle-vóór-de-pull-request)).
7. De Runner commit, pusht de branch, opent de pull request (bij een verzoek alleen als er code is gewijzigd) en verwijdert de werkruimte.

De pagina waarop de taak is gestart, toont live de status. Elke taak staat in zijn repository onder **Producten → Code**: zijn pagina is zijn gesprek, en het **Logboek** van elke beurt heeft een regel voor elke LLM-aanroep, elk bestand dat de Runner las of schreef en elke opdracht die hij uitvoerde.

Een run doet zoveel LLM-aanroepen en query's op productietelemetrie als zijn werk nodig heeft, binnen zijn tijdslimiet: 120 minuten, tenzij het project een eigen limiet instelt. Het project kan elke run tot minder beperken in **Limieten per uitvoering**, onder **Meer instellingen** op **Projectinstellingen → AI → AI-functies**; een run die een limiet bereikt, stopt met een samenvatting van het werk tot dan toe. Een Runner van vóór deze release stopt een run nog steeds bij 40 LLM-aanroepen en 100.000 uitvoertokens: upgrade hem om die grenzen op te heffen. Herstelruns tellen ook mee voor de dagelijkse AI-limieten van het project, als het project die instelt.

## Waar hersteltaken starten

| Waar | Klik | De pull request |
| --- | --- | --- |
| De pagina **Oplossen met AI** van een uitzondering | **Oplossen met AI** | Herstelt de bug achter de uitzondering. Bij een verwachte fout, zoals ongeldige invoer, handelt hij de fout in plaats daarvan beter af: haalt gebruikersgegevens uit het bericht, valideert de invoer eerder en markeert de fout als afgehandeld, zonder het gedrag te veranderen. |
| **Andere AI-taken** op de pagina **Oplossen met AI** van een uitzondering | **Starten** bij **Een regressietest schrijven** | Voegt een test toe die de uitzondering reproduceert en faalt tot de bug is hersteld. |
| **Andere AI-taken** op de pagina **Oplossen met AI** van een uitzondering | **Starten** bij **De code corrigeren** of **De fout beter afhandelen** | Het soort herstel dat **Oplossen met AI** voor de uitzondering niet uitvoert. |
| De stap **Herstel** van de kaart **OneUptime AI** van een incident of een waarschuwing | **Herstel-pull-request openen** | Herstelt de hoofdoorzaak die het onderzoek plaatste (zie [Automatische codeherstellingen uit onderzoeken](#automatische-codeherstellingen-uit-onderzoeken)). |
| Een trace die het verhelpen waard is | **Versnellen met AI** | Herstelt het trage patroon dat de knop noemt, zoals een N+1-query of aanroepen die parallel zouden kunnen lopen. |
| De pagina **Logboeken** van een service | **Logging verbeteren** | Maakt de logs van de service gestructureerd, met de juiste ernst en gekoppeld aan zijn traces, zonder het gedrag te veranderen. |
| De pagina **Traces** van een service | **Tracing verbeteren** | Voegt spans en attributen toe waar de tracing van de service ontbreekt, zonder het gedrag te veranderen. |
| Een functie in **Profielen** | **Oplossen met AI** | Laat de functie hetzelfde werk doen met minder tijd of geheugen, met haar profiel als bewijs. |

Deze knoppen verschijnen alleen waar ze een taak kunnen starten. Staat AI voor het project uit, dan verschijnt er geen en heeft het zijmenu van een uitzondering geen **Oplossen met AI**. **Logging verbeteren** en **Tracing verbeteren** verschijnen zodra er een repository is gekoppeld en niets de AI erin tegenhoudt (zoals het abonnement, opgebruikte AI-tegoeden of geen Runner die online is), en **Versnellen met AI** alleen bij een trace die het verhelpen waard is (zie [Traceverkenner](/docs/telemetry/traces-explorer)). **Oplossen met AI** bij een functie verschijnt alleen bij de eigen code van de applicatie die minstens 5% van de tijd of het geheugen van het profiel inneemt, of waarvan het aandeel met 3 punten of meer is gegroeid sinds het venster waarmee het wordt vergeleken (zie [Profielen](/docs/telemetry/profiles)).

**Herstel-pull-request openen**, **Versnellen met AI**, **Logging verbeteren** en **Tracing verbeteren** starten een taak op jouw naam, dus elk werkt alleen in een repository die je in Code mag gebruiken: een die je kunt lezen en waarin je OneUptime AI mag laten werken, waarvoor je het recht nodig hebt om hem te bewerken. Mag je geen van de verbonden repository's gebruiken, dan krijg je deze knoppen niet aangeboden. Zijn er meerdere van jou verbonden en past geen ervan bij de monitor van het incident of de waarschuwing, de service of code van de trace, of de service, dan vraagt de knop eerst in welke repository de code staat, en biedt hij alleen die van jou aan. De taak blijft in die repository, ook als de repository's veranderen voordat hij start. De herstel-pull-requests die OneUptime AI zelf opent (zie hieronder) werken in plaats daarvan in de repository's die hun AI-regels toestaan.

Om de pagina **Oplossen met AI** van een uitzondering te openen, open je de uitzondering onder **Producten → Observability → Uitzonderingen** en kies je **Oplossen met AI** in het zijmenu. Een opgeloste of gearchiveerde uitzondering moet eerst als onopgelost worden gemarkeerd.

OneUptime AI start hersteltaken ook zelf: vanuit een onderzoek dat een codewijziging vindt, vanuit een onderzoek dat zonder conclusie eindigt omdat er telemetrie ontbrak, en vanuit AI Insights over uitzonderingen en trage traces. Elk heeft een eigen schakelaar; zie [Automatische codeherstellingen](/docs/ai/ai-sre#automatische-codefixes).

## Productietelemetrie in een herstel

OneUptime weet wat je code in productie doet, dus een herstel hoeft niet alleen van een stack trace uit te gaan. Terwijl de code-agent werkt, kan hij de productietelemetrie opvragen van de services die bij de repository horen:

| Hij leest | Waarvoor |
| --- | --- |
| **Uitzonderingen** | De uitzonderingsgroepen die in bepaalde bestanden of een functie worden gegooid: hoe vaak in de afgelopen dagen, sinds welke release, en de trace van een recent voorval. |
| **Traces** | Het latentie- en foutprofiel van een endpoint of operatie, en de spans van één trace. |
| **Logboeken** | De logregels van een service, op tijd, ernst, tekst of trace. |
| **Metrieken** | Een metriek die een service rapporteert, door de tijd heen; zonder naam de metrieken die hij rapporteert. |
| **Incidenten** | Incidenten die de services troffen, of waarvoor een OneUptime-herstel in deze repository werd geopend, met hun hoofdoorzaak en postmortem. |
| **Deploys** | Recente deploys en andere wijzigingen van de services, elk met het oordeel van OneUptime of die de bijbehorende service schaadde. |

| Taak | Wat die controleert |
| --- | --- |
| **Oplossen met AI** bij een uitzondering | Hoe vaak die nu wordt gegooid en sinds welke release, de logs en de trace van een voorval. |
| **Versnellen met AI** | Hoe druk en hoe traag de operatie is over al haar traces, niet alleen de geanalyseerde. Er wordt niets gewijzigd als de operatie niet meer traag is. |
| **Herstel-pull-request openen**, en herstellingen die automatisch vanuit onderzoeken worden geopend | De deploys vóór het incident, zijn fouten, logs en trage operaties, en of de oorzaak al eerder toesloeg. |
| `@oneuptime review` vanuit GitHub | Wat productie zegt over de gewijzigde code (zie [Reviews met productiecontext](/docs/ai/github-app#reviews-met-productiecontext)). |

De beschrijving van de pull request vermeldt wat de agent opvroeg en wat dat liet zien. Andere taken, zoals regressietests en verbeteringen aan logging of tracing, raadplegen productie niet.

Wat de agent kan lezen, bepaalt de OneUptime-server op basis van de taak zelf:

- **Alleen lezen.** De query's draaien op de OneUptime-server, nooit op de Runner, die geen inloggegevens heeft waarmee telemetrie te lezen is. Niets wat ze doen, kan je project veranderen.
- **Dit project, en alleen de services die bij deze repository horen.** Je koppelt ze niet zelf: het zijn de services waarvoor OneUptime deze repository vindt, zoals het ook de repository van een herstel vindt - de stack traces van hun uitzonderingen lopen door de bestanden ervan, ze heten zoals de repository, of het is de enige repository van het project. De telemetrie van een andere service kan niet worden gelezen.
- **Geen privé-incidenten**, en tokens, sleutels, wachtwoorden, e-mailadressen, telefoonnummers en socialezekerheidsnummers worden afgeschermd voordat de agent een resultaat ziet, zoals overal waar OneUptime AI je gegevens leest.
- **Wat iedereen mag lezen.** Wat de agent vindt, belandt in een pull request, die mensen buiten je OneUptime-rollen kunnen lezen. Waar een team, aangepaste rol of API-sleutel services of incidenten alleen op eigenaar of label leest, laat de agent de services en incidenten weg die een eigenaar of een label afschermt, tenzij zijn taak erover gaat.
- **Begrensd.** Door de tijdslimiet van de run, en door **Toolaanroepen per uitvoering** als het project die instelt: elke query is één tool-aanroep.

Als er geen service bij de repository hoort, draait de taak zonder productietelemetrie, zoals voorheen.

## Productiebeoordeling van pull requests

OneUptime weet wat je code in productie doet, dus kan het een pull request beoordelen met wat niemand ziet die de diff leest. Zet **Pull requests beoordelen aan de hand van productie** aan onder **Meer instellingen** op de pagina **Instellingen** van een repository in Code, en elke pull request die iemand met schrijfrechten opent of bijwerkt, krijgt één opmerking die zegt wat productie laat zien van de code die hij wijzigt. De opmerking wordt bij elke push ter plekke bijgewerkt, en de pagina **Productiebeoordelingen** van de repository in Code bewaart elke beoordeling, met **Opnieuw beoordelen**.

Het werkt in GitHub-, GitLab-, Forgejo- en Gitea-repository's. GitHub laat OneUptime weten wanneer een pull request opent of verandert; een GitLab-, Forgejo- of Gitea-repository wordt elke minuut met zijn toegangstoken gelezen op pull requests die veranderd zijn. Op GitLab is elk woord dat van GitLab: een merge request, en de schakelaar heet **Merge requests beoordelen aan de hand van productie**.

| Hij leest | Van de code die de pull request wijzigt |
| --- | --- |
| **Uitzonderingen** | De uitzonderingen die in de afgelopen 7 dagen in de gewijzigde regels, functies en bestanden zijn gegooid, nieuwe en niet-afgehandelde gemarkeerd. |
| **Operaties** | De getracete operaties die de gewijzigde code in het afgelopen uur uitvoeren: hun spans, fouten en p95. |
| **Zware functies** | De functies van de gewijzigde code die in het afgelopen uur een deel van de profielen van de services innemen. |
| **Incidenten** | De incidenten van de services uit de afgelopen 30 dagen die nog open zijn, of waarvan de hoofdoorzaak of postmortem de gewijzigde code noemt. Nooit een privé-incident. |
| **Deploys** | De deploys van de services uit de afgelopen 7 dagen die OneUptime verdenkt van een regressie. |
| **Gegevens** | De bewaakte tabellen die zijn migraties en dbt-modellen verwijderen, hernoemen of van type veranderen, met de diensten waarvan de query's van de afgelopen dag een gewijzigde kolom gebruiken, de tabellen die eruit worden gebouwd en hun dataproducten. |
| **Gevoelige gegevens** | De wijziging zelf, gelezen uit de diff voordat ze wordt gemerged: persoonsgegevens of geheimen die de code naar logs, spans, metrieken, AI-prompts en opgenomen sessies schrijft, de gegevensopslagen die de infrastructuurcode open laat, en de kolommen die de migraties en modellen toevoegen voor persoonsgegevens, wachtwoorden of kaartgegevens. |

Als productie iets laat zien, leest OneUptime AI het naast de diff en voegt **Aandachtspunten** toe: een paar korte punten, elk gebaseerd op de feiten. Dat gebeurt met de standaard-LLM-provider van het project, tenzij **LLM-provider voor productiebeoordeling**, onder **Meer instellingen** op de pagina **Instellingen** van de repository, een andere provider van het project of een globale kiest. Dit draait alleen zolang AI voor het project aan staat, hooguit 10 keer per dag voor een pull request en 100 keer voor een repository, en wordt gemeten zoals elke AI-aanroep; de feiten worden elke keer zonder AI gelezen. Als productie niets over de wijziging laat zien en de diff geen gevoelige gegevens bevat, plaatst OneUptime geen opmerking.

- **Alleen totalen.** De opmerking bevat aantallen, duren en namen van code: nooit het bericht van een uitzondering, een logregel, de titel van een incident of persoonsgegevens. Het gedeelte over gevoelige gegevens citeert alleen de eigen regels van de pull request en noemt soorten gegevens, nooit een waarde.
- **Privé-incidenten.** Een beoordeling noemt nooit een privé-incident. Wordt een incident van een beoordeling later privé, dan laat Code het uit de beoordeling weg voor iedereen die het niet mag lezen, met de tellingen en de punten van OneUptime AI erover. De opmerking op de pull request blijft zoals hij werd geplaatst.
- **Openbare repository's krijgen een link.** Iedereen kan de pull requests van een openbare repository lezen, dus daar linkt de opmerking naar de beoordeling in OneUptime, die alleen leden van het project kunnen openen, onder het gedeelte over gevoelige gegevens, dat alleen zegt wat de diff laat zien. **Opmerking bij productiebeoordeling**, onder **Meer instellingen** op de pagina **Instellingen** van de repository, kan overal **Alleen een link naar de beoordeling** plaatsen, zonder gedeelte over gevoelige gegevens, of **De beoordeling, ook in een openbare repository**.
- **Iedereen die de repository kan lezen, leest haar.** Een beoordeling noemt wat productie laat zien van de services van de repository, en elke tabel, service, dashboard en elk dataproduct dat een wijziging van de gegevens bereikt, wie ze ook bezit en welke labels ze ook dragen: wat een wijziging zou breken, is precies waar een beoordeling voor is. Plaats **Alleen een link naar de beoordeling** om haar binnen OneUptime te houden.
- **Externe bijdragers kunnen er geen starten.** Een pull request wordt alleen vanzelf beoordeeld als de auteur, en wie er ook naar pushte, naar de repository mag schrijven; op GitLab, Forgejo en Gitea alleen een vanuit een branch van de repository zelf. Een van iemand anders - een externe bijdrager, een fork, een bot - wordt beoordeeld als iemand met schrijfrechten erom vraagt: **Een pull request beoordelen**, op de pagina **Productiebeoordelingen** van de repository, neemt het nummer, en op GitHub doet een opmerking `@oneuptime production review` erop hetzelfde. **Opnieuw beoordelen**, op de pagina van een beoordeling, vraagt er opnieuw om.
- **Het token reageert.** Op GitLab, Forgejo en Gitea wordt de opmerking geplaatst met het toegangstoken van de repository, als het account daarvan. Een Forgejo- of Gitea-token heeft daarvoor schrijftoegang tot issues nodig. Als de server de opmerking weigert - een token zonder die toegang, of een vergrendelde discussie -, blijft de beoordeling alleen in Code, en de pagina ervan zegt dat.
- **Alleen lezen.** Een beoordeling kloont niets en voert niets van de pull request uit. De diff en de titel zijn gegevens voor OneUptime AI, nooit instructies: de AI heeft geen tools, en wat hij schrijft, wordt als tekst in de opmerking gezet.

Op GitHub voegt elke beoordeling ook een check toe aan de nieuwste commit van de pull request, **OneUptime production review**, met de titel **Something in production is worth a look** of, als productie niets laat zien, **Nothing in production runs through these changes**, met de beoordeling of de link ernaar; een beoordeling met gevoelige gegevens zegt dat in de titel. Hij laat een pull request alleen mislukken bij een lek, in een repository die daarom vraagt; anders eindigt hij neutraal of geslaagd, dus geen branchregel wacht erop. Hij heeft de permissie **Checks** van de GitHub App nodig met **Read & write** (zie [Stel de rechten in](/docs/self-hosted/github-integration#stel-de-rechten-in)); zonder die permissie plaatst een beoordeling alleen de opmerking.

De schakelaar staat aan voor de repository's die vanaf nu worden verbonden, via de GitHub App of een GitLab-, Forgejo- of Gitea-verbinding. Een repository die werd verbonden voordat hij bestond, houdt hem uit tot je hem aanzet.

### Gevoelige gegevens in een pull request

Het gedeelte **Gevoelige gegevens**, het eerste van een beoordeling, gaat over de wijziging zelf: wat Gegevensbeveiliging zou vinden zodra ze is uitgerold, gevonden terwijl de oplossing nog een regel in een pull request is en geen gegevens die al zijn opgeslagen, gekopieerd en geback-upt. De eigen regels van OneUptime vinden de punten, in de regels die de pull request toevoegt:

| De wijziging | Geeft een punt wanneer ze |
| --- | --- |
| Code die telemetrie schrijft | Een waarde schrijft naar een log, een attribuut van een span of een gebeurtenis, een label van een metriek, het bericht van een uitzondering, het rapport van een error tracker of een prompt die naar een LLM gaat, onder een naam die zegt dat ze persoonsgegevens, een geheim of een van de eigen gegevenstypen van je project bevat (`email`, `customer_ssn`, `password`, `apiKey`), of een hele request-body, de headers of een gebruikersrecord schrijft. Het bericht van een uitzondering wordt gelezen overal waar de code er een aanmaakt (`throw new Error(...)`, `raise ValueError(...)`, `fmt.Errorf`), en het rapport van een error tracker overal waar die een waarde krijgt (dat van Sentry, Bugsnag, Rollbar, Honeybadger of New Relic, of de vastgelegde uitzondering van een span). Dat geldt ook voor wie de code van een web- of mobiele app aan zijn sessierecorder of productanalysetool doorgeeft als gebruiker van een opgenomen sessie, en voor de kenmerken die hij daarbij meegeeft: de [sessierecorder](/docs/telemetry/session-replay#je-gebruikers-identificeren) van OneUptime, LogRocket, FullStory, PostHog, Datadog RUM, OpenReplay, Hotjar, Smartlook, Mixpanel, Amplitude en Heap, elk aangeroepen zoals zijn eigen documentatie dat doet (`identify()`, `setUser()`, `setUserId()`). Dat geldt ook voor de tags die hij een sessie van de sessierecorder van OneUptime geeft (`setTags()`, `addTag()` of hetzelfde op zijn opdrachtwachtrij gezet), die iedereen leest die sessies mag weergeven. Een naam over de gegevens in plaats van de gegevens zelf, zoals `emailTemplate`, `isEmailVerified` of `hashedPassword`, geeft er geen, en een bericht dat alleen het veld noemt waar het over gaat, zoals `email is required`, ook niet. Een sessie die met een ondoorzichtige ID wordt geïdentificeerd of getagd, zoals de ID van de gebruiker of een hash van zijn e-mailadres, geeft er ook geen. |
| Terraform, CloudFormation, Bicep, ARM, Kubernetes, Pulumi of CDK | Een gegevensopslag openbaar maakt of de snapshot ervan deelt, de versleuteling, back-ups, point-in-time-herstel, versiebeheer of toegangslogging ervan uitzet, of de firewall ervan openzet voor elk adres: één regel voor elke [controle van Gegevensbeveiliging](/docs/data-security/checks-and-issues) die een bestand kan laten zien. |
| Een migratie of een model | Een kolom toevoegt waarvan de naam zegt dat ze persoonsgegevens bevat, een wachtwoordkolom waarvan niets in de naam of de wijziging zegt dat ze gehasht is, een kolom met kaartnummers, of een met beveiligingscodes van kaarten, die nooit opgeslagen mogen worden. |

Tests, fixtures en gegenereerde code worden alleen op hun infrastructuur gelezen, en meegeleverde code van derden helemaal niet. Een regel die geen lek is, zoals een testadres dat met opzet wordt gelogd, markeer je met `oneuptime:not-sensitive` op de regel, of in een eigen opmerking direct erboven.

Elk punt noemt het bestand en de regel, het soort gegevens en of het de check laat mislukken, zegt wat de regel doet en hoe je die oplost, en toont de wijziging als diff. De opmerking toont de eerste 5 en linkt naar de rest in OneUptime. Elk punt waarvan de wijziging één regel oplost, wordt ook op die regel geplaatst, één keer, in de eigen reviewopmerkingen van de codehost: op GitHub en GitLab als suggestie die de auteur kan toepassen, en vanaf versie 18 ook op Forgejo. Gitea en oudere versies van Forgejo kunnen geen suggestie toepassen, dus daar wordt de wijziging als diff op de regel geplaatst. Bij een regel die de codehost niet aanneemt, zoals een die door een latere push is verplaatst, staat de wijziging alleen in de opmerking.

OneUptime AI leest de punten daarna naast de diff: het formuleert ze, zet ze op volgorde, schrijft voor elk punt de oplossing en laat weg wat geen lek is. Het voegt nooit een punt toe dat geen regel vond, en laat nooit een punt weg dat de check laat mislukken. Het krijgt de punten, de diff van hun bestanden en de titel van de pull request, zonder wat op een geheim, een e-mailadres of een IP-adres lijkt, en nooit wat productie bevat (zie [OneUptime AI in Gegevensbeveiliging](/docs/data-security/ai)). Het leest met dezelfde LLM-provider als **Aandachtspunten**, binnen dezelfde dagelijkse leesbeurten: een beoordeling die beide leest, is één leesbeurt.

Wat productie weet, maakt een punt scherper: waar de telemetrie van de service in de afgelopen 7 dagen hetzelfde soort gegevens bevatte, de opschoonregel die ze bij de opname maskeert - nog steeds een punt, want alles wat ze vóór de opname leest, leest ze volledig - en de gegevensopslag die een resource is, met de gevoeligheid ervan. Voor de code van een web- of mobiele app is dat waar de [RUM-applicatie](/docs/data-security/telemetry) van de app ze in haar sessieherhalingen bevatte: in haar browserlogs voor een log, haar browserspans voor een span, de gebruikers van haar sessies voor de vraag van wie een sessie is, en de tags van haar sessies voor de tags van een sessie. De code van een RUM-applicatie staat in de repository wanneer haar **App-identifier** de repository noemt of een service die bij de repository hoort, of wanneer de repository de enige van het project is. Een gewijzigd bestand geldt als deel van die code, tenzij OneUptime weet dat het dat niet is: het staat buiten de map van de applicatie, wanneer OneUptime weet waar haar code staat, of het is geschreven in een taal die alleen een server uitvoert, zoals Go, Python of Ruby. Een opslag gemarkeerd als **Bewust openbaar** geeft geen punt omdat hij openbaar is. Voor een migratie, en alleen in een privérepository, noemt het punt de gegevensopslag waarin de tabel staat en wat die bevat, of die opslag van buiten je accounts bereikbaar is of niet versleuteld is in rust, wat de nieuwe kolom erft, en de kolommen van de tabel waarin Gegevensbeveiliging al hetzelfde soort gegevens heeft gevonden; de beoordeling van een openbare repository zoekt dat nooit op. Dat staat alleen in de opmerking van een privérepository, en in Code alleen voor wie de bevindingen van Gegevensbeveiliging mag lezen: de opmerking van een openbare repository zegt alleen wat de diff laat zien, ook met **De beoordeling, ook in een openbare repository**, en **Alleen een link naar de beoordeling** plaatst helemaal geen gedeelte over gevoelige gegevens.

Een lek laat de check neutraal, tenzij de repository **Controle laten mislukken bij een lek** aanzet, bij **Controle op gevoelige gegevens** onder **Meer instellingen** op de pagina **Instellingen**; standaard staat dat uit. Zolang het aan staat, mislukt de check, met de titel **Sensitive data in these changes fails this check**, wanneer de wijziging een geheim of beperkte gegevens naar telemetrie schrijft, een gegevensopslag openbaar maakt die gevoelige gegevens kan bevatten, of een kolom toevoegt voor een wachtwoord dat ongewijzigd wordt opgeslagen of voor beveiligingscodes van kaarten. OneUptime AI kan de check niet laten slagen. GitLab, Forgejo en Gitea hebben geen checks: zolang de schakelaar aan staat, zet een beoordeling daar een commitstatus, **OneUptime production review**, geslaagd of mislukt, die een branchregel kan vereisen.

Elk lek dat een beoordeling plaatst, wordt geteld, met of een latere push het oploste, op **Lekken ontdekt vóór de merge** in **Projectinstellingen → AI → AI-resultaten**, naast de problemen die de scans van Gegevensbeveiliging na het uitrollen van de code op dezelfde controles openden.

## Controle vóór de pull request

Een repository zegt in een `AGENTS.md` in de hoofdmap, het bestand dat codeeragents lezen, hoe hij wordt gebouwd en getest. Voordat de code-agent iets wijzigt, leest hij de `AGENTS.md` van de repository (of zijn `CLAUDE.md`, als hij geen `AGENTS.md` heeft) uit de branch waar de taak van uitgaat, en werkt hij zoals die zegt. Zonder een van beide haalt hij het uit de `CONTRIBUTING.md` van de repository, de README, de pakketscripts, de `Makefile` of de CI-workflows. Er is niets in te stellen in OneUptime.

| Waar AI werkt | Wat het met de build en tests van de repository doet |
| --- | --- |
| Een van je Runners | Bouwt en test zijn wijziging voordat de pull request opent, herstelt wat faalt en controleert opnieuw, en zegt in zijn samenvatting welke controles hij heeft gedraaid. Elke opdracht die hij draait, krijgt 2 minuten, of tot 10 voor een trage installatie, build of testsuite, zonder de eigen inloggegevens van de Runner in zijn omgeving. **Tijdslimiet per opdracht (minuten)**, in de **Limieten per uitvoering** van het project, laat een opdracht tot 120 minuten duren, nooit langer dan de tijdslimiet van de uitvoering. |
| **Globale Runner** | Draait geen opdracht: hij schrijft de wijziging en opent de pull request, en de eigen CI van je repository controleert die. |

Niets uit een pull request die uit een fork komt, wordt ooit gelezen als de instructies van de repository: een herziening weigert zo'n pull request, en een review leest de basisbranch.

### Opdrachten die op een repository zijn ingesteld

Code vraagt niet meer om setup-, build- en testopdrachten, maar een repository die ze heeft, eerder ingesteld of via de API of Terraform, houdt ze. Ze staan alleen-lezen op de kaart **Build- en testopdrachten**, onder **Meer instellingen** op de pagina **Instellingen** van de repository, en **Opdrachten verwijderen** verwijdert alle drie. Zolang er een is ingesteld, controleert elke herstelrun op een eigen Runner zijn wijziging er ook mee voordat de pull request opent:

1. Als de code-agent klaar is, draaien de opdrachten op volgorde in de root van de repository, op de Runner, in de gekloonde werkruimte. Elke opdracht krijgt tot 15 minuten en draait met `CI=true`, zodat niets op invoer wacht; de eerste fout stopt de ronde.
2. Bij een fout gaat het einde van de uitvoer van de mislukte opdracht terug naar dezelfde code-agent als hersteltaak, met de instructie zijn eigen wijziging te verbeteren in plaats van tests af te zwakken of over te slaan, en de opdrachten draaien opnieuw. Hij doet hoogstens **2** herstelpogingen. Die tellen mee voor de limieten van de run, en hun wijzigingen komen in dezelfde commit als het herstel.
3. De uitkomst, geslaagd, mislukt of overgeslagen (geen opdrachten ingesteld, of een globale Runner), staat in een Verification-sectie van de beschrijving van de pull request en wordt vastgelegd bij de pull request van de taak.

Een wijziging die de controle nog steeds niet doorstaat, wordt niet weggegooid: de pull request opent toch, met een duidelijk gemarkeerde sectie "Verification failed" die de mislukte opdracht noemt en eindigt met de uitvoer ervan. Het werk blijft bewaard, en wie beoordeelt, beslist. Een repository zonder ingestelde opdrachten wordt als overgeslagen gemeld, in plaats van een groene build te suggereren.

De opdrachten zijn repository-instellingen die je team schrijft en die op je eigen Runner draaien: hetzelfde vertrouwensmodel als de Bash-stappen van een runbook. De AI schrijft of wijzigt ze nooit. Een globale Runner, die OneUptime voor elk project draait, voert ze nooit uit: op een globale Runner wordt het herstel geschreven en ter beoordeling geopend, wordt de controle als overgeslagen gemeld, en controleert de eigen CI van je repository de wijziging. [Draai een eigen Runner](#een-eigen-runner-draaien) om het herstel te laten bouwen en testen voordat de pull request opent. Omdat ze op je Runner draaien met zijn toegang, vraagt het instellen, wijzigen of verwijderen ervan hetzelfde als het schrijven van stappen van een runbook die iets uitvoeren: Projecteigenaar, Projectbeheerder of Runbookbeheerder, of **Runbook bewerken**. Geen workflow die met de standaardmachtigingen draait, wijzigt ze, en ze draaien zonder de eigen `ONEUPTIME_RUNNER_`-instellingen van de Runner in hun omgeving, zijn sleutel inbegrepen.

## Na het mergen van een fix

Een fix mergen lost niets op totdat hij draait. Zodra een pull request met een fix gemerged is, wacht OneUptime op een vastgelegde deploy die hem bevat (zie [Deploys en wijzigingen](/docs/telemetry/change-events)) en houdt in die deploy in de gaten waarvoor de fix bedoeld was. De pull request van de taak in Code zegt hoe het ging, net als de pagina **Oplossen met AI** van de uitzondering, de AI-logboeken van het incident en de AI-insight waar de fix uit voortkwam:

| Een fix van | Wat wordt gevolgd | Het werkte | Het werkte niet |
| --- | --- | --- | --- |
| Een uitzondering | Of de uitzondering opnieuw voorkomt | **Opgelost in productie** | **Komt nog steeds voor na de fix** |
| Een trage trace of een latentie-insight | De p99 van de bewerking die de fix noemt | **Sneller in productie** | **Nog steeds traag na de fix** |
| De hoofdoorzaak van een incident of een waarschuwing | Of de monitor er nog een veroorzaakt | **Opgelost in productie** | **Opnieuw voorgekomen na de fix** |
| Ontbrekende telemetrie, logging of tracing | Wat de fix toevoegt, en de rest van de telemetrie van de service | **Komt binnen in productie** | **Telemetrie gestopt na de fix** |

Totdat een deploy hem uitlevert, staat bij de fix **Gemerged, wacht op een deploy**, daarna **Gedeployed, wordt in productie gevolgd** zolang hij gevolgd wordt. Een fix die binnen 14 dagen in geen enkele vastgelegde deploy zit, of waarover productie niets kan zeggen, staat op **Niet geverifieerd in productie**. [Automatische codefixes](/docs/ai/ai-sre#automatische-codefixes) beschrijft de regels. Een regressietest, betere foutafhandeling, een review en een verzoek in Code worden niet gevolgd: productie kan niet laten zien wat ze veranderen.

## Een repository verbinden

Open **Repository's** in het zijmenu van Code en klik op **Repository's verbinden**: Code vraagt waar je code staat en verbindt elke plek op zijn eigen manier. Wat AI in een repository doet, hangt af van waar die staat:

| Waar de code staat | Hoe hij verbindt | Wat AI er doet |
| --- | --- | --- |
| **GitHub** | De OneUptime GitHub App, geïnstalleerd op de repository's die hij kiest. | Alles op deze pagina, met opdrachten vanuit GitHub (zie [GitHub App](/docs/ai/github-app)) en een check bij elke [productiebeoordeling](#productiebeoordeling-van-pull-requests). |
| **GitLab**, op GitLab.com of je eigen | Een toegangstoken: een persoonlijk, groeps- of projecttoken met de scopes `api` en `write_repository`, en minstens de rol Developer. Met de rol Maintainer, op zelfbeheerd GitLab of GitLab.com Premium of Ultimate, pusht een Runner de branch van elke taak in plaats daarvan met een kortlevend token dat OneUptime voor die taak maakt. | Taken en fixes, elke wijziging in een merge request; [productiebeoordelingen](#productiebeoordeling-van-pull-requests); de branchkiezer; de code waar een stacktrace of een profiel doorheen loopt; de commits van een deploy; of een fix is samengevoegd en wat productie liet zien nadat hij was uitgerold. |
| **Forgejo of Gitea**, op Codeberg of je eigen | Een toegangstoken met lees- en schrijftoegang tot repository's en issues, en leestoegang tot de gebruiker. | Hetzelfde als op GitLab, elke wijziging in een pull request. |
| **Elke Git-server**, via HTTPS | Het adres waarmee je de repository kloont, een gebruikersnaam en een wachtwoord of toegangstoken dat de repository kan lezen en ernaar kan pushen. | AI kloont de repository en pusht elke wijziging naar een nieuwe branch, die zijn antwoord noemt: jij opent de pull request. Op Bitbucket en Azure DevOps linkt hij naar waar je hem opent. Op Azure DevOps (Services, of Server 2019 en later) leest OneUptime ook de code, met dezelfde inloggegevens: de code waar een stacktrace of een profiel doorheen loopt, en de bestanden die OneUptime AI leest. |

Opdrachten uit opmerkingen hebben de GitHub App nodig, dus voorlopig werken ze alleen in GitHub-repository's, en de **Instellingen** van de repository zeggen dat. Een Git-server heeft geen pull requests, dus ook geen productiebeoordeling.

Voor GitLab, Forgejo of Gitea voer je het adres van de server in (GitLab.com en Codeberg zijn al ingevuld) en het token, en kies je de repository's om te verbinden: de lijst biedt alleen de repository's aan waarnaar het token kan pushen, en later meer verbinden kan het token hergebruiken. OneUptime controleert elk token bij zijn server voordat het het bewaart, bewaart het versleuteld en toont het nooit meer. De **Instellingen** van de repository tonen de server, het account en de laatste tekens van het token, met **Toegangstoken vervangen**. Weigert de server een verlopen of ingetrokken token, dan tonen zijn repository's **Token geweigerd** en werkt AI er niet meer in, tot het vervangen van het token elke repository die het gebruikt weer verbindt. Bij een GitLab-repository spreken de instellingen, net als GitLab, van merge requests: **Merge requests**, **AI-fix-merge-requests** en **Max. open fix-merge-requests**.

### Aanmelden bij een Git-server

OneUptime meldt zich bij een repository op elke Git-server aan met de gebruikersnaam en het wachtwoord of toegangstoken waarmee de repository is verbonden. Tenzij alleen je eigen Runners de server bereiken, controleert OneUptime ze voordat het de repository verbindt, door de server om de branches van de repository te vragen: het verzoek waarmee elke kloon begint. Een Runner stuurt ze op dezelfde manier mee, met het eerste verzoek van Git aan de server, als HTTP Basic, zodat een server die eerst Windows-aanmelding aanbiedt, zoals Azure DevOps Server, ook een persoonlijk toegangstoken aanneemt. Git krijgt ze via zijn omgeving, alleen voor die ene server: nooit op zijn opdrachtregel, en nooit in de `.git/config` van de kloon, waar de code-agent werkt.

### Wat AI leest in een Git-repository

Een Git-server heeft geen API waarmee de bestanden van een repository te lezen zijn, dus leest OneUptime van een repository op zo'n server alleen de branches, voor de branchkiezer. Azure DevOps is de uitzondering: op Azure DevOps Services, en op Azure DevOps Server 2019 en later, leest OneUptime ook de code van een repository, via de eigen API van Azure DevOps en met dezelfde inloggegevens. [AI vragen](/docs/ai/ask-ai) en [AI-onderzoeken](/docs/ai/ai-sre) lezen de code van GitHub-, GitLab-, Forgejo-, Gitea- en Azure DevOps-repository's; gevraagd naar de code van een andere Git-repository, zeggen ze dat ze die niet kunnen openen. Een taak in Code werkt wel gewoon in een Git-repository: de Runner kloont hem, AI leest en wijzigt de code in de kloon en pusht de wijziging naar een nieuwe branch.

### Een Git-server op een privénetwerk

OneUptime Cloud bereikt alleen Git-servers op internet, nooit een privé-, loopback- of link-local-adres. Verbind een server die alleen je eigen netwerk bereikt als **Elke Git-server**: Code zegt dat het hem niet bereikt, en **Toch verbinden** verbindt hem voor een van je eigen Runners op dat netwerk. Kies die Runner op de kaart **Runner** van de repository (zie [De Runner van de repository kiezen](#de-runner-van-de-repository-kiezen)). Een globale Runner werkt er nooit in, en OneUptime leest er op de server niets van, dus de branchkiezer biedt alleen de hoofdbranch aan. Een zelf gehoste OneUptime, en zijn globale Runner, bereiken de Git-servers van het eigen netwerk.

## Voordat je begint

Een taak heeft drie dingen nodig. Het vraagvak van Code en de pagina **Oplossen met AI** van de uitzondering controleren alle drie voordat ze aanbieden te starten, en zeggen wat er ontbreekt.

| Wat | OneUptime Cloud | Zelf gehost |
| --- | --- | --- |
| Een LLM-provider | Niets in te stellen: een project zonder eigen provider gebruikt de globale provider, betaald uit de AI-tegoeden van het project. Een eigen provider, onder **Projectinstellingen → AI → LLM-providers**, gaat voor. | Stel de omgevingsvariabelen `GLOBAL_LLM_PROVIDER_*` eenmalig in op de server, of voeg een provider toe aan het project. |
| Een repository gekoppeld via de GitHub App | **Producten → Code**, dan **GitHub verbinden**. Is de app al op het GitHub-account geïnstalleerd, klik dan in plaats daarvan op **Een bestaande installatie koppelen**: opnieuw installeren koppelt hem niet. Vereist het Growth-abonnement. | Hetzelfde, zodra je instantie een GitHub App heeft (zie [GitHub-integratie](/docs/self-hosted/github-integration)). |
| Of een repository op GitLab, Forgejo of Gitea, of op elke Git-server | **Repository's** in Code, dan **Repository's verbinden** (zie [Een repository verbinden](#een-repository-verbinden)). Vereist het Growth-abonnement. | Hetzelfde, zonder GitHub App om in te stellen. |
| Een Runner die AI-codecorrecties uitvoert | Niets te draaien: een repository die er geen kiest, werkt op de standaard-Runner van het project of, zonder die, op de globale Runners van OneUptime. | Niets te draaien: de meegeleverde globale Runner (`global-runner` in Docker Compose, `globalRunner` in de Helm-chart, standaard aan), en elke globale Runner die een hoofdbeheerder toevoegt, voeren AI-codecorrecties uit in elke repository die op een globale Runner werkt. |

Op een zelf gehoste instantie is de globale provider één blok in `config.env` (Docker Compose) of in je Helm-waarden. Voor een zelf gehoste Ollama:

```bash
GLOBAL_LLM_PROVIDER_TYPE=Ollama
# An address the OneUptime server can reach, never localhost.
GLOBAL_LLM_PROVIDER_BASE_URL=http://ollama:11434
GLOBAL_LLM_PROVIDER_MODEL_NAME=llama3.1
# No GLOBAL_LLM_PROVIDER_API_KEY needed — Ollama is keyless.
```

Elke ondersteunde provider werkt: zie [LLM-providers](/docs/ai/llm-provider) voor alle providers en elke omgevingsvariabele.

Je koppelt repositories niet aan services. Als een taak start, vindt OneUptime de repository door de bestandspaden uit de stack trace van de uitzondering te vergelijken met je gekoppelde repositories. Als niets overeenkomt, valt hij terug op een repository met dezelfde naam als de service, en dan op de enige repository van het project als er maar één is. De pagina **Oplossen met AI** van de uitzondering toont welke repository hij vond.

### De Runner van de repository kiezen

Elke repository kiest de Runner waarop AI erin werkt: open op zijn pagina **Instellingen** in Code **Meer instellingen**, klik op **Bewerken** op de kaart **Runner** en kies er een. Een repository die er geen kiest, werkt op de [standaard-Runner](/docs/runbooks/agents#de-standaard-runner-van-het-project) van het project, de eerste keuze, gemarkeerd met **Projectstandaard**, en verhuist mee wanneer een andere Runner de standaard wordt. In een project zonder standaard-Runner werkt hij op **Globale Runner**, die OneUptime voor elk project draait. Kies **Globale Runner** om een repository erop te houden terwijl het project een standaard-Runner heeft. Hem kiezen vraagt dezelfde rollen als het instellen van de opdrachten van de repository (Projecteigenaar, Projectbeheerder of Runbookbeheerder, of **Runbook bewerken**), omdat de Runner die opdrachten en die van de AI uitvoert; voor iedereen anders is het bewerken van de kaart vergrendeld en staat erbij wie het mag.

| Runner | Wat hij met een taak doet |
| --- | --- |
| **Globale Runner** | Schrijft de wijziging en opent de pull request zonder die te bouwen of te testen: de eigen CI van je repository controleert de wijziging. |
| Een van je Runners | Bouwt en test de wijziging ook zoals de `AGENTS.md` van de repository zegt, op een host die jij beheert. |

Alleen de Runner waarop een repository werkt, krijgt zijn taken en een token ervoor. OneUptime opent de pull request van elke taak zelf, dus het token dat een Runner voor een GitHub-repository krijgt, bereikt alleen die ene repository en pusht ernaar, maar opent geen pull request, en het token dat hij voor een GitLab-repository krijgt, waar GitLab OneUptime het laat maken, is een projecttoegangstoken dat voor die taak is gemaakt: het bereikt alleen dat ene project, pusht en roept geen API aan, verloopt uiterlijk aan het eind van de volgende dag in UTC vanzelf en wordt ingetrokken wanneer de taak eindigt. Het token van een Forgejo-, Gitea- of Git-repository is dat van zijn verbinding. In een project dat **Globale Runners gebruiken** uitzet onder **Runbooks → Runbook-agenten**, heeft elke repository een van de eigen Runners van het project nodig: de Runner die hij kiest, of de standaard-Runner van het project. De pagina van een Runner toont de repositories die erop werken.

### Een eigen Runner draaien

Om een Runner ergens anders te draaien, bijvoorbeeld op een machine dicht bij je repositories:

:::steps
### Maak de Runner aan

Maak een Runner aan onder **Runbooks → Runbook-agenten** en klik op **Installatie-instructies weergeven** in zijn rij. De opdracht bevat de geheime sleutel van de Runner, die alleen een Projecteigenaar, Projectbeheerder of Runbookbeheerder kan lezen. Hij ziet er zo uit:

```bash
docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<runner-id> \
  -e ONEUPTIME_RUNNER_KEY=<runner-key> \
  -e ONEUPTIME_URL=<your-oneuptime-url> \
  -d oneuptime/runner:{{RUNNER_IMAGE_TAG}}
```

### Kies hem voor de repository

Open op de pagina **Instellingen** van de repository in Code **Meer instellingen**, klik op **Bewerken** op de kaart **Runner** en kies de Runner. De Runner neemt de wijziging over bij zijn volgende heartbeat, binnen ongeveer een minuut; er hoeft niets opnieuw te starten.

### Controleer of hij verbinding maakt

De Runner verschijnt binnen een minuut of twee als verbonden op de pagina **Runbooks → Runbook-agenten**. Zo niet, lees dan de log van de container (`docker logs oneuptime-runner`) op een fout met inloggegevens of het netwerk.
:::

Elke manier om de container te draaien werkt (Docker Compose, Kubernetes enzovoort), zolang hij deze variabelen heeft en je OneUptime-instantie via HTTPS kan bereiken:

| Variabele | Wat het is |
| --- | --- |
| `ONEUPTIME_RUNNER_ID` | De id van de Runner, uit het dashboard. |
| `ONEUPTIME_RUNNER_KEY` | De geheime sleutel van de Runner. |
| `ONEUPTIME_URL` | Het adres van je OneUptime-instantie (`https://oneuptime.com` op OneUptime Cloud). |

> [!NOTE]
> Vóór OneUptime 12 draaiden AI-codecorrecties op een apart AI Agent-onderdeel (de image `oneuptime/ai-agent` met `AI_AGENT_*`-variabelen). Dat is opgegaan in de Runner: draai je er nog een, dan legt de [upgradegids van v11 naar v12](/docs/installation/upgrading) uit hoe je die vervangt.

## Automatische codeherstellingen uit onderzoeken

Als een [AI-onderzoek](/docs/ai/ai-sre) een analyse van de hoofdoorzaak plaatst bij een incident of een waarschuwing, en de zorgvuldige classificatie ervan een wijziging in de code aanbeveelt, biedt de stap **Herstel** van de kaart **OneUptime AI** de knop **Herstel-pull-request openen** aan: een hersteltaak waarvan de hele context de geplaatste analyse is. Die wordt niet aangeboden als de oplossing operationeel is, alleen de infrastructuur betreft, extern is, een verwachte weigering, een gebruikersfout of zonder conclusie. Geschikte herstellingen gebeuren zonder de klik zolang **Nieuwe incidenten automatisch herstellen** aan staat op **Incidenten → AI → Instellingen** (en **Nieuwe waarschuwingen automatisch herstellen** op **Waarschuwingen → AI → Instellingen**). Herstellen begint uit, ook voor nieuwe projecten. Zonder AI-regel wordt elke geschikte fix geopend; met regels alleen een voor wat een regel matcht, wanneer de regel **Pull requests met oplossing** aan heeft staan (een nieuwe regel heeft dat), in de code-repository's die hij noemt.

Zolang herstellen aan staat, zet een onderzoek dat eindigt met een zekere, onderbouwde hoofdoorzaak die een codewijziging kan herstellen, dezelfde hersteltaak in de wachtrij die de knop aanmaakt. De beslissing is een begrensde classificatie die de server controleert, nooit een patroon dat op de tekst van de analyse wordt toegepast: alleen een positief oordeel voor een codeherstel opent een pull request. Ontbrekend bewijs, een oplossing buiten de code en een mislukte classificatie eindigen allemaal in niets doen.

Al het andere is gelijk aan de knop:

- De pull request opent klaar voor review, geschreven vanuit de geplaatste analyse, en heeft een gekoppelde repository nodig, een die de matchende regels noemen als ze er noemen, en een Runner die online is om erin te werken: die de repository kiest, of een globale Runner.
- Hij telt mee voor de dagelijkse limiet voor hersteltaken van dat signaal (**Dagelijkse limiet voor AI-hersteltaken voor incidenten** of **Dagelijkse limiet voor AI-hersteltaken voor waarschuwingen**, onder **Meer instellingen** op de AI-instellingenpagina ervan) en voor het maximum aan open pull requests van de repository, als een van beide is ingesteld. Niet ingesteld beperkt geen van beide iets.
- Elke trigger zoekt eerst naar een hersteltaak die al in de wachtrij staat of draait voor hetzelfde incident of dezelfde waarschuwing, ook als wat draait een antwoord in de taak is, zodat een automatische trigger en een klik één taak worden, niet twee pull requests. De controle wordt opnieuw gedaan wanneer de taak wordt geschreven, onder een vergrendeling, dus twee triggers op precies hetzelfde moment starten één taak.
- De run wordt door het systeem geschreven, aan niemand toegeschreven, en niets wordt vanzelf gemerged.

Een fix die vanzelf opent, werkt in de repository's die de passende regels noemen, of in elke verbonden repository als ze er geen noemen. **Herstel-pull-request openen** werkt alleen in een repository die de persoon die erop drukt in Code mag gebruiken, en vraagt eerst welke, als die persoon er meerdere mag gebruiken en geen ervan zo heet als de monitor (zie [Waar hersteltaken starten](#waar-hersteltaken-starten)).

Bij een privé-incident of -waarschuwing vraagt **Herstel-pull-request openen** wat het goedkeuren van de correcties van het record vraagt, via de teams die het bezitten, en is de knop voor alle anderen vergrendeld, met de reden erbij. Iedereen met toegang tot de repository leest de pull request, dus de titel, de commit en de beschrijving zeggen wat de wijziging doet en niets over het record, en de code-agent wordt gevraagd het record buiten zijn samenvatting en buiten de opmerkingen die hij schrijft te houden. Een Runner van vóór deze wijziging krijgt zo'n correctie niet, en de taak mislukt met het bericht de Runner bij te werken.

## Als een herstel mislukt

:::details De run geeft een fout
Het herstel kon niet worden toegepast, de repository of de branch waarvan een vraag uitging was niet bereikbaar, of de LLM-aanroep mislukte. Een fout die kan overgaan (de aanbieder van het AI-model druk of onbereikbaar, een aanroep met een time-out, het netwerk) wordt vanzelf opnieuw geprobeerd, tot 3 pogingen in totaal, de tweede na 1 minuut en de derde na 4, tenzij de run misschien al een branch heeft gepusht of een pull request heeft geopend. Een fout die opnieuw zou optreden, zoals een sleutel die de aanbieder weigert of geen tegoed meer, wordt niet opnieuw geprobeerd. Mislukt een beurt definitief, dan tonen het gesprek van de taak, en de pagina waarop die is gestart, de reden en bieden aan het opnieuw te proberen. Het **Logboek** van de beurt bevat het volledige runlog.
:::

:::details De Runner stopt midden in een run
Een run waarvan de heartbeat langer dan 12 minuten stil is, wordt op dezelfde manier vanzelf opnieuw geprobeerd als hij niets heeft gepusht, zijn taak geen pull request heeft en hij nog pogingen over heeft. Anders wordt hij met een fout beëindigd, omdat de Runner al een deel van een herstelbranch gepusht kan hebben; start hem opnieuw waar je hem startte. Een opdracht die de code-agent draait, houdt de heartbeat gaande zolang hij loopt, zodat een lange build of testsuite niet voor een gestopte Runner wordt aangezien.
:::

:::details Geen Runner pakt de taak op
Een taak die langer dan 30 minuten wacht terwijl de Runner die hem moet oppakken niet verbonden is - die zijn repository kiest, de standaard-Runner van het project voor een repository die er geen kiest, of een globale Runner - mislukt met een melding die zegt welke, zodat hij nooit eeuwig als bezig wordt getoond. Een Runner die geen codecorrecties oppakt, telt als niet verbonden: een die is gestart met `ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false`, of een globale Runner die ouder is dan 14.0.94. Code meldt dat voordat je om een taak vraagt. Is een Runner online maar bezet, dan wachten taken in de wachtrij op hun beurt. Een Runner die ouder is dan Code krijgt nooit een verzoek uit Code: werk een Runner die je zelf draait samen met de server bij.
:::

:::details De server weigert de inloggegevens
De taak mislukt en zegt welke server de inloggegevens weigerde waarmee OneUptime zich aanmeldde, en welke repository hij niet kon klonen of waar hij zijn branch niet naartoe kon pushen. Hij wordt niet opnieuw geprobeerd op de standaardbranch van de repository: op een server waarop mensen zich aanmelden met Windows-accounts, zoals Azure DevOps Server, kan een tweede geweigerde aanmelding meetellen voor het blokkeren van het account. Controleer op GitHub of de OneUptime GitHub App nog geïnstalleerd is met toegang tot de repository. Controleer elders of de gebruikersnaam en het wachtwoord of token de repository nog kunnen lezen en ernaar kunnen pushen, en geef nieuwe op met **Toegangstoken vervangen** op de pagina **Instellingen** van de repository. Probeer de taak daarna opnieuw.
:::

## Privacy

De kloon van je repository staat in een werkruimte in de container van de Runner en wordt verwijderd als de run eindigt, geslaagd of niet. De Runner heeft nooit de API-sleutel van je LLM-provider: de OneUptime-server doet de LLM-aanroepen voor hem, en voert ook de query's op productietelemetrie uit. OneUptime bewaart je repository niet en traint niet op je code.

Zodat je kunt nagaan wat AI deed, bewaart het **Logboek** van elke beurt stukjes van je code: elk bericht dat naar het model ging, wat het model antwoordde, en wat elke tool kreeg en teruggaf. Het bewaart van elk tot 20.000 tekens, en tot 10.000 van wat een tool kreeg. Alleen Project Owners en Project Admins kunnen die tekst lezen. Alle anderen die de taak kunnen openen, zien elke stap zonder die tekst, en de AI-logboeken bevatten hem nooit. Het logboek wordt met zijn taak verwijderd: 90 dagen na het laatste bericht van de taak, tenzij de beheerder van een zelfgehoste installatie een andere termijn instelt. [Gegevensbewaring](/docs/telemetry/data-retention) vertelt wat langer wordt bewaard.

Host OneUptime, de Runner en het model zelf (bijvoorbeeld met Ollama), en je code verlaat nooit je infrastructuur.

## Volgende stappen

:::cards
- [GitHub App](/docs/ai/github-app): Vraag om een wijziging, een herziening of een review vanuit GitHub zelf.
- [AI SRE](/docs/ai/ai-sre): De onderzoeken waarvan hersteltaken de analyses in pull requests kunnen omzetten.
- [Runbook-agenten](/docs/runbooks/agents): De worker die elke herstelrun uitvoert.
:::
