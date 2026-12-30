# Uitzonderingen

Uitzonderingen volgen verzamelt de fouten die uw code gooit en groepeert elk voorval van dezelfde fout tot één uitzondering, met de stacktrace, het verloop en de verzoeken waarin ze optrad. Werk ze af als een takenlijst: verhelpen, oplossen of de ruis archiveren, en laat AI een pull request openen voor de uitzonderingen die het kan verhelpen.

:::cards
- [Waar uitzonderingen vandaan komen](#waar-uitzonderingen-vandaan-komen): Spans en logboeken die uw services al sturen.
- [De lijst beoordelen](#de-lijst-beoordelen): Onopgelost eerst, ruis verborgen.
- [De pagina van een uitzondering](#de-pagina-van-een-uitzondering): Stacktrace, voorvallen en context.
- [Verhelpen met AI](#verhelpen-met-ai): Een pull request met de oplossing, of een regressietest.
- [Nieuwe en stijgende uitzonderingen vinden en oplossen met AI](#nieuwe-en-stijgende-uitzonderingen-vinden-en-oplossen-met-ai): Pull requests voor de uitzonderingen die OneUptime vindt.
:::

## Waar uitzonderingen vandaan komen

U stuurt uitzonderingen niet apart. OneUptime vindt ze in de telemetrie die uw services al sturen:

- een uitzonderingsgebeurtenis op een span, wat `recordException()` van OpenTelemetry schrijft;
- een logboek met de attributen `exception.type`, `exception.message` of `exception.stacktrace`;
- een logboek met ernst Error of Fatal waarvan het bericht een stacktrace bevat, als het logboek niet binnen een span is geschreven (de span meldt ze dan al).

Elk voorval wordt met de eerdere voorvallen van dezelfde fout gegroepeerd tot één uitzondering:

```mermaid title="Hoe een voorval bij zijn uitzondering komt"
flowchart TB
    span["Uitzonderings-<br/>gebeurtenis op een span"] --> fp["Vingerafdruk: service,<br/>type, bericht, stack"]
    log["Foutlogboek met<br/>een stacktrace"] --> fp
    fp --> seen{"Eerder gezien?"}
    seen -->|"Nee"| new["Nieuwe uitzondering,<br/>niet opgelost"]
    seen -->|"Ja"| count["Opnieuw geteld;<br/>heropend als opgelost"]
```

- **Eén uitzondering per service en fout.** De vingerafdruk wordt gemaakt uit de service, het uitzonderingstype, het bericht en de stacktrace. Waarden die per aanroep veranderen, gaan er eerst uit: UUID's en andere ID's, tijdstempels, IP- en e-mailadressen, en getallen van zeven cijfers of meer. Zo zijn `Order id=1042 not found` en `Order id=2077 not found` één uitzondering. Een nieuwe uitzondering wordt in plaats daarvan gegroepeerd op haar type en de functies en bestanden van uw eigen code in de stacktrace: regelnummers, bibliotheekframes en het bericht tellen niet mee, zodat varianten uit dezelfde code één uitzondering zijn. Zonder stacktrace groepeert haar bericht haar, zoals hierboven, waarbij ook kaartnummers in groepen, Amerikaanse Social Security-nummers en telefoonnummers, internationale inbegrepen, worden weggelaten, zodat `Invalid SSN 123-45-6789 on file` en `Invalid SSN 987-65-4321 on file` één uitzondering zijn, net als `call +44 20 7946 0958 failed` en `call +49 30 123456 failed`. Uitzonderingen die vóór deze groepering zijn vastgelegd, houden de hunne.
- **Een nieuw voorval heropent een opgeloste uitzondering.** Gebeurt ze opnieuw nadat u haar oploste, dan hield de oplossing geen stand, en de uitzondering wordt gemarkeerd als **Regressie**. Een voorval van vóór het oplossen dat OneUptime pas later bereikt, heropent haar niet.
- **Een gearchiveerde uitzondering blijft gearchiveerd.** Haar nieuwe voorvallen worden nog geteld, maar sturen geen meldingen meer.

> [!TIP]
> Om een verwachte fout buiten Uitzonderingen volgen te houden, zoals ongeldige invoer die uw service weigerde, zet u het attribuut `error.class` op `user-error` of `expected-denial` op de uitzonderingsgebeurtenis van de span. OneUptime legt er dan geen uitzondering voor vast.

## Voordat u begint

- **Binnenkomende spans of logboeken.** Instrumenteer uw services met [OpenTelemetry](/docs/telemetry/open-telemetry). Het tabblad **Installatiegids** toont de code voor uw taal.
- **Een rol die telemetrie mag lezen.** Projecteigenaar, Projectbeheerder, Projectlid, Kijker, Telemetriebeheerder, Telemetrielid of Telemetriekijker, of een aangepaste rol met de machtiging Read Exceptions. Oplossen en archiveren vraagt Projecteigenaar of Projectbeheerder, of de machtiging Edit Exceptions.

## De lijst beoordelen

:::steps
### Uitzonderingen openen

Ga naar **Producten → Observability → Uitzonderingen**. De badge op het tabblad **Uitzonderingen** telt de onopgeloste problemen, en de lijst opent op de uitzonderingen onder **Niet opgelost**.

### Een status kiezen

Wissel tussen **Niet opgelost**, **Opgelost**, **Gearchiveerd** en **Alle**. De grafiek boven de lijst toont hoeveel voorvallen in de loop van de tijd **Niet-afgehandeld** en hoeveel **Afgehandeld** waren. Een rij gemarkeerd als **Regressie** kwam terug nadat ze was opgelost, en een rij gemarkeerd als **Nieuw** werd voor het eerst gezien in de afgelopen 24 uur.

Elke rij toont ook hoeveel gebruikers de uitzondering in de gekozen periode trof, en een kleine grafiek van haar voorvallen in die periode. Een voorval noemt zijn gebruiker met het attribuut `user.id`, `enduser.id` of `enduser.pseudo.id`, op de uitzonderingsgebeurtenis, de span of het logrecord, of de resource; voorvallen die geen gebruiker noemen, worden niet geteld. Een gebruikers-ID die een opschoonregel verborg, wordt nooit als gebruiker geteld. Een gehashte ID telt nog steeds één keer, als verborgen gebruiker; voorvallen waarvan de ID geredigeerd of gemaskeerd is, tellen als gebeurtenissen met een verborgen gebruiker, omdat ze niet van elkaar te onderscheiden zijn.

### Kiezen wat als probleem telt

**Problemen**, de standaard, verbergt gebruikersfouten en verwachte weigeringen, zodat de lijst toont wat een oplossing nodig heeft. **Gebruikersfouten** toont alleen die, en **Alle** toont elke uitzondering.

### Zoeken en filteren

Typ een zoekopdracht zoals `type:TypeError env:production`, zie [Zoeksyntaxis](/docs/telemetry/search-syntax#uitzonderingen), of klik op een waarde in de zijbalk **Filters**: een service, een host of andere bron, een **Uitzonderingstype**, een **Omgeving** of een **Error Class**. Klik op het minteken naast een waarde om die uitzonderingen juist uit te sluiten. **Aan mij toegewezen** toont alleen de uitzonderingen die aan u zijn toegewezen, en het sorteermenu ordent de lijst op **Laatst gezien**, **Voor het eerst gezien** of **Meeste gebeurtenissen**.

**Opgeslagen weergaven** bewaart de lijst onder een naam, voor iedereen in het project: de zoekopdracht, de filters, het tijdsbereik, de status, wat als probleem telt, **Aan mij toegewezen**, de sortering en de paginagrootte. Een weergave met **Aan mij toegewezen** toont iedereen de uitzonderingen die aan hem of haar zijn toegewezen, en **Weergave wissen** zet de lijst terug zoals die eerst opent. Het adres van de pagina noemt de weergave die u koos, zodat een link die u deelt haar opent. Verder werken opgeslagen weergaven zoals in de [Logboekverkenner](/docs/telemetry/logs-explorer#een-weergave-opslaan).

### Een uitzondering openen

Klik op een rij om de pagina van de uitzondering te openen.
:::

## De pagina van een uitzondering

Elke pagina van een uitzondering opent onder dezelfde kop: haar type en bericht, haar status, of ze werd afgehandeld, haar foutklasse en omgeving, en haar gegevens: hoe vaak ze optrad, wanneer ze voor het eerst en het laatst werd gezien, haar service en aan wie ze is toegewezen. Op elke pagina behalve **Instellingen**, die eigen knoppen heeft, staan **Oplossen** en **Archiveren** ernaast, en het ⋯ naast die knoppen bevat **Oplossen in volgende release** en **Monitor maken**.

Het zijmenu van de pagina groepeert wat u met een uitzondering doet:

| Pagina | Wat die toont |
| --- | --- |
| **Overzicht** | **Waar het gebeurde**: de regel in uw code waar ze werd opgeworpen. Haar verloop in de tijd, en haar laatste voorval: de release, de omgeving, de vingerafdruk, de span, de trace en de gebruikerssessie. Bovenaan de uitleg van OneUptime AI over wat er gebeurde, als AI aan staat. |
| **Stack trace** | De frames van de stack. Voor browsercode de oorspronkelijke bestanden en regels, zodra u [Source maps](/docs/telemetry/source-maps) voor de release uploadt. |
| **Voorvallen** | Elk voorval, met de tijd, het bericht en de trace waarin het optrad. |
| **Context** | De attributen van het laatste voorval, de sessie-opname als die er is, en de stappen die ertoe leidden. |
| **Logboeken** | De logboeken die rond het laatste voorval zijn geschreven. |
| **Oplossen met AI** | Eén AI-taak die de uitzondering verhelpt met een pull request, en de andere taken eronder ingeklapt. |
| **Instellingen** | De uitzondering oplossen of archiveren. Staat onder **Beheren**, dat eerst ingeklapt is. |
| **Auditlogboeken** | Wie de uitzondering heeft opgelost, gearchiveerd, toegewezen of samengevoegd, en wanneer. Staat ook onder **Beheren**. |

**Waar het gebeurde** toont het eerste frame van uw eigen code, de waarschijnlijkste plek waar de fout werd opgeworpen: het oorspronkelijke bestand en de oorspronkelijke regel zodra een source map het frame heeft opgelost, de code eromheen als de map die bevat, en tot drie frames van uw code die het aanriepen. Zonder frame in uw eigen code toont de kaart het binnenste frame van de stacktrace. **Volledige stack trace bekijken** opent elk frame op **Stack trace**. Als het laatste voorval geen gestructureerde frames heeft vastgelegd, toont de kaart de eerste regels van de stacktrace zoals ze zijn (de laatste regels van een Python-traceback, waar de fout staat), en een uitzondering zonder stacktrace heeft geen kaart.

## Oplossen, heropenen en archiveren

De knoppen bovenaan de pagina van de uitzondering en het ⋯ ernaast, haar pagina **Instellingen** en het menu ⋯ op haar rij in de lijst wijzigen de status:

| Actie | Wanneer u die gebruikt | Wat er daarna gebeurt |
| --- | --- | --- |
| **Oplossen** | U hebt de oplossing uitgerold. | Ze verlaat de lijst **Niet opgelost**. Een nieuw voorval heropent haar. |
| **Oplossen in volgende release** | De oplossing komt in uw volgende release. | Ze verlaat de lijst **Niet opgelost**. Voorvallen uit de release waarin ze het laatst werd gezien, heropenen haar niet, en een voorval uit elke andere release wel. |
| **Heropenen** | De oplossing werkte niet. | Ze is weer niet opgelost. |
| **Archiveren** | Het is ruis die u niet wilt verhelpen. | Ze verlaat de lijst. Nieuwe voorvallen worden geteld maar sturen geen meldingen meer. |
| **Uit het archief halen** | U wilt er weer van horen. | Ze staat weer in de lijst waar ze thuishoort. |

**Oplossen in volgende release** staat in het ⋯ bovenaan de pagina van de uitzondering, in het menu ⋯ van de rij, onder **Bulkacties** en op **Instellingen**, zolang de voorvallen van de uitzondering hun release noemen: het resource-attribuut `service.version`.

**Instellingen** toont wie de uitzondering het laatst heeft opgelost of gearchiveerd, en wanneer. De knoppen daar heten **Markeren als opgelost** of **Markeren als onopgelost**, en **Archiveren** of **Uit het archief halen**.

Om er meerdere tegelijk te wijzigen, vinkt u hun rijen in de lijst aan, of het vakje boven de rijen voor alle uitzonderingen op de pagina, en gebruikt u dezelfde acties onder **Bulkacties**. Zijn alle uitzonderingen op de pagina aangevinkt, dan biedt de balk boven de rijen aan om alle uitzonderingen te selecteren die bij de zoekopdracht en filters van de lijst passen, op alle pagina's, tot 10.000 tegelijk; een actie vraagt dan eerst om bevestiging voordat die ze wijzigt. Het resultaat toont welke uitzonderingen zijn gewijzigd, welke zijn gelaten zoals ze waren, en waarom.

**Toewijzen**, onder **Toegewezen aan** in de kop van de uitzondering, geeft haar aan één persoon of één team; klik op de naam om haar aan iemand anders te geven, en op het × ernaast om de toewijzing op te heffen. Elke rij toont van wie ze is, haar menu ⋯ biedt **Aan mij toewijzen**, en **Toewijzen aan…** onder **Bulkacties** wijst er meerdere tegelijk toe. De persoon aan wie ze is toegewezen, of elk lid van het team, krijgt een melding zoals de rij **Uitzondering aan mij toegewezen** van hun [Meldingsinstellingen](/docs/notifications/notification-settings) aangeeft; wie haar toewees, krijgt er geen.

**Monitor maken**, in het ⋯ bovenaan de pagina van de uitzondering, opent een nieuwe [uitzonderingen-monitor](/docs/monitor/exceptions-monitor) voor het type van deze uitzondering in haar service, om u te waarschuwen als ze opnieuw optreedt. Alleen wie monitoren mag maken, krijgt deze knop te zien.

**Activiteit**, onderaan het **Overzicht** van de uitzondering, toont wie haar wanneer heeft gewijzigd, nieuwste eerst: wie haar heeft opgelost, heropend, gearchiveerd of toegewezen, een andere uitzondering met haar heeft samengevoegd of er een heeft gesplitst, en wanneer ze terugkwam nadat ze was opgelost. Elke wijziging staat er, gedaan op de pagina van de uitzondering, in de lijst, onder **Bulkacties**, via de API of door OneUptime zelf, en een wijziging met een API-sleutel draagt de naam van de sleutel.

## Foutklassen

Elke uitzondering heeft een foutklasse, die zegt wiens probleem het is. OneUptime AI stelt die in wanneer het een inzicht over de uitzondering beoordeelt, zoals een nieuwe of sterk toenemende uitzondering: zie [AI SRE](/docs/ai/ai-sre#inzichten-proactieve-detectie). Een uitzondering die het niet heeft beoordeeld, blijft `unknown`.

| Klasse | Wat die betekent | In **Problemen** |
| --- | --- | --- |
| `code-fault` | Een fout in de code. De enige klasse die AI uit zichzelf verhelpt. | Ja |
| `infrastructure` | Een time-out, een verbroken verbinding of uitgeputte middelen. | Ja |
| `unknown` | Nog niet ingedeeld. | Ja |
| `user-error` | Het gevolg van ongeldige invoer van een gebruiker. | Nee |
| `expected-denial` | Een controle die haar werk doet, zoals een geweigerde aanmelding. | Nee |

Met **Verwachte uitzonderingen archiveren** aan, in de instellingen van AI-inzichten, worden uitzonderingen die de beoordeling als verwachte weigeringen herkent voor u gearchiveerd.

## Uitleggen met AI

Bovenaan het **Overzicht** van een uitzondering vraagt **Uitleggen met OneUptime AI** aan OneUptime AI wat er misging. Het leest de stack trace, de trace en de logboeken van het laatste voorval en de deploys van de service rond het moment waarop de uitzondering begon, en antwoordt in de kaart **Wat er gebeurde**:

| Onderdeel | Wat het zegt |
| --- | --- |
| **Wat er gebeurde** | Een zin of twee, hoe zeker OneUptime AI is, en waar de fout zit: de code, een afhankelijkheid, de infrastructuur, ongeldige invoer of de configuratie. |
| **Waarschijnlijke hoofdoorzaak** | De oorzaak, en het frame, de span, de logregel of de deploy die haar laat zien. |
| **Voorgestelde oplossing** | Wat er moet veranderen. |
| **Waar te kijken** | De frames van de stack trace die u eerst opent. |
| **Volgende stappen** | Hoogstens drie stappen om haar te bevestigen of op te lossen. |

De uitleg wordt bij de uitzondering bewaard, zodat de volgende die haar opent hem meteen leest, en **Opnieuw uitleggen** vraagt een nieuwe. **Oplossen met AI** opent de pagina **Oplossen met AI** van de uitzondering, en **Een vervolgvraag stellen** opent Ask AI over de uitzondering.

ID's, e-mail- en IP-adressen en tokens worden verwijderd uit alles wat wordt verstuurd, en van de attributen van een span worden er maar een paar verstuurd, zoals de route en de statuscode. De uitleg gebruikt de LLM-provider en de AI-tegoeden van het project en wordt niet aangeboden zolang **AI inschakelen** uit staat. Iedereen die de uitzondering mag lezen, kan er een vragen.

Onder de kaarten toont **Vergelijkbare uitzonderingen** tot vijf andere uitzonderingen die op deze lijken: het **Zelfde bericht** zodra de waarden eruit zijn, de **Zelfde plek in de code** in uw code, of een **Vergelijkbaar bericht** met grotendeels dezelfde woorden. Eén oorzaak kan in meerdere uitzonderingen terechtkomen, dus **Controleren met OneUptime AI** zegt van elke of het **Waarschijnlijk dezelfde bug**, **Een verwante bug** of **Een andere bug** is, en waarom. De controle gebruikt de AI-tegoeden van het project en wordt niet aangeboden zolang **AI inschakelen** uit staat. Het antwoord wordt bewaard tot de volgende keer dat er een uitzondering optreedt.

Voeg een uitzondering die OneUptime AI **Waarschijnlijk dezelfde bug** noemt en die bij dezelfde service hoort, met deze samen via **Samenvoegen** ernaast: haar voorvallen, de eerdere en elk nieuw, tellen vanaf dan bij deze uitzondering en staan op haar pagina, en ze verdwijnt uit de lijst. **Samengevoegd met deze uitzondering** eronder toont wat is samengevoegd, en **Splitsen** ernaast, of op de eigen pagina van een samengevoegde uitzondering, geeft haar haar eigen plek in de lijst terug, met haar voorvallen sindsdien. Samenvoegen en splitsen vereisen toestemming om uitzonderingen te bewerken. Wie een uitzondering heeft samengevoegd, en wie haar heeft gesplitst, staat op haar pagina **Auditlogboeken**; de uitzondering waarmee ze is samengevoegd krijgt geen vermelding, want er is niets veranderd wat iemand erop had ingesteld.

## Verhelpen met AI

De pagina **Oplossen met AI** begint met één taak, die u start met **Oplossen met AI**. Die loopt als AI-taak die een pull request opent in uw coderepository, en wat de pull request doet, hangt af van de [foutklasse](#foutklassen) van de uitzondering:

| Foutklasse | Wat de pull request doet |
| --- | --- |
| `user-error` of `expected-denial` | Handelt de fout beter af, zonder te veranderen wat de code doet: controleert de invoer eerder met een duidelijk bericht, houdt gebruikersgegevens uit het bericht en markeert de fout als afgehandeld. |
| Elke andere, of nog niet ingedeeld | Vindt de hoofdoorzaak in uw code en verhelpt die. |

Drie stappen eronder leggen uit hoe het werkt: de taak leest de stacktrace en vindt de code die de uitzondering opwierp, wijzigt die code in uw repository op een eigen branch, en opent een pull request die u kunt beoordelen. Er verandert niets totdat u hem samenvoegt. Zodra de taak heeft gelopen, heet de knop **Opnieuw oplossen**, of **Opnieuw proberen** als de poging mislukte of geen oplossing vond.

De sectie **Andere AI-taken**, eronder ingeklapt, opent de andere pull requests met **Starten**:

| Taak | Wat de pull request doet |
| --- | --- |
| **De code corrigeren** | Verhelpt de hoofdoorzaak. Staat in de lijst als **Oplossen met AI** een verwachte fout afhandelt. |
| **De fout beter afhandelen** | Handelt een verwachte fout beter af, zoals hierboven. Staat in de lijst als **Oplossen met AI** de code verhelpt. |
| **Een regressietest schrijven** | Voegt een test toe die de uitzondering reproduceert en faalt totdat de bug is verholpen. Verhelpt de bug zelf niet. |

AI heeft eerst drie dingen nodig: een LLM-provider, een gekoppelde repository (op GitHub, GitLab, Forgejo of Gitea, of op elke Git-server), en een AI-agent die online is om de taak uit te voeren. De pagina controleert elk van de drie en linkt naar wat ontbreekt. De taken pauzeren zolang de uitzondering opgelost of gearchiveerd is. Zie [Code](/docs/ai/ai-agent). Een taak starten vraagt toestemming om de repository te bewerken waarin ze werkt: wie de uitzondering alleen mag lezen, ziet haar taken maar kan er geen starten.

## Nieuwe en stijgende uitzonderingen vinden en oplossen met AI

Elke 15 minuten doorzoekt OneUptime uw uitzonderingen op nieuwe, op uitzonderingen die plotseling veel vaker optreden en op services waarvan de uitzonderingen geen stacktrace hebben, en legt wat het vindt vast als AI-inzichten, met het bewijs. Daarna onderzoekt OneUptime AI elk ervan dat aanhoudt en opent een pull request voor elk inzicht dat het kan oplossen wanneer oplossen aan staat. Er wordt nooit iets samengevoegd: uw team beoordeelt elke pull request.

| Bevinding | Wanneer OneUptime die vastlegt | De pull request |
| --- | --- | --- |
| **Nieuwe uitzondering** | Een uitzondering die in de afgelopen 48 uur voor het eerst is gezien, 3 keer of vaker is opgetreden en nog steeds optreedt. In de eerste 24 uur van een service, als nog niemand kan zeggen welke van haar fouten nieuw zijn, pas vanaf 50 keer. Een uitzondering die terugkomt nadat OneUptime haar bevinding heeft gesloten, krijgt een nieuwe. | Verhelpt de uitzondering, of handelt haar beter af. |
| **Piek in uitzonderingen** | Een uitzondering die meer dan 48 uur geleden voor het eerst is gezien en in het afgelopen uur 10 keer of vaker is opgetreden, met 5 keer of meer haar uurtempo van de 24 uur daarvoor. | Verhelpt de uitzondering, of handelt haar beter af. |
| **Ontbrekende stack trace** | De uitzonderingen die een service de afgelopen dag vastlegde, hebben geen stacktrace en zijn samen 20 keer of vaker opgetreden. | Laat de service bij elke uitzondering een stacktrace vastleggen. |

De pull request van een nieuwe of stijgende uitzondering is de eigen AI-taak van de uitzondering, die haar pagina **Oplossen met AI** start, en hij wacht tot OneUptime AI de bevinding heeft onderzocht. Vindt het de schuldige code (`code-fault`), dan verhelpt de pull request die, zoals **De code corrigeren** doet. Vindt het een verwachte fout (`user-error` of `expected-denial`), dan handelt de pull request de fout beter af, zoals **De fout beter afhandelen** doet. Elk ander oordeel opent zelf geen pull request. Met **Verwachte uitzonderingen archiveren** aan wordt een verwachte weigering in plaats daarvan gearchiveerd en krijgt die geen pull request.

OneUptime AI opent er alleen zelf een voor een uitzondering die in uw eigen code is opgeworpen: een uitzondering waarvan de stacktrace een frame van uw code bevat, en niet alleen frames van bibliotheken of de runtime. Een pull request die iemand zonder samenvoegen sloot, pauzeert de automatische voor die uitzondering. Iedereen kan er nog steeds elk ervan vragen met **Oplossen met AI** op de bevinding.

### Inschakelen

**Uitzonderingen → AI → Instellingen** bevat twee schakelaars: **Nieuwe en stijgende uitzonderingen vinden**, standaard aan voor elk project (alleen-lezen; wijzigt geen code), en **Nieuwe en stijgende uitzonderingen oplossen met pull requests**, uit totdat u deze aanzet. Zolang **Nieuwe en stijgende uitzonderingen vinden** uit staat, horen nieuwe en stijgende uitzonderingen zoals voorheen bij de AI-inzichten: zie [AI SRE](/docs/ai/ai-sre#inzichten-proactieve-detectie). Staat **AI inschakelen** uit, dan worden ze nog gevonden, maar doet OneUptime AI er niets mee. Om pull requests te openen heeft OneUptime AI een repository nodig die in [Code](/docs/ai/ai-agent) is gekoppeld: de pagina zegt eerst wat ontbreekt. De code van elke repository wordt gewijzigd op de Runner die de repository in Code kiest.

OneUptime AI opent zelf maximaal 5 pull requests per dag (UTC), voor alle telemetrie die het oplost samen, één per bevinding, en nooit meer dan de limiet van een repository voor open AI-pull requests.

### AI-regels

Zonder regel onderzoekt OneUptime AI elke gevonden uitzondering en opent voor elke uitzondering die het kan oplossen een pull request zolang oplossen aan staat. De **AI-regels** onder **Meer instellingen** beperken dat, in drie stappen:

| Stap | Wat die beslist |
| --- | --- |
| **Overeenkomst** | Welke services: de gekozen services, die met bepaalde labels of die waarvan de naam bij een patroon past. |
| **Onderzoeken** | **Meteen**, of **Alleen als het na een wachttijd nog gevonden wordt**: een uitzondering die tijdens de wachttijd verdwijnt, wordt niet onderzocht. |
| **Herstel** | **Niet herstellen**, **Eerst om goedkeuring vragen** of **Herstellen zonder te vragen**. Eerst vragen laat de pull request aan een persoon over: de bevinding biedt **Oplossen met AI** aan. |

Onder **Meer velden** kiest een regel de coderepositories, de MCP-servers en de LLM-provider die OneUptime AI ervoor mag gebruiken. Is er niets gekozen, dan mag het ze allemaal gebruiken, en de standaard-LLM-provider van het project. De **AI-context** van de regel bevat [notities over waar hij op van toepassing is](/docs/ai/ai-context#de-eigen-notities-van-een-ai-regel), die OneUptime AI na die van het project leest.

### Zien wat het deed

- **Uitzonderingen → AI → Inzichten** toont wat OneUptime vond, elke bevinding met haar bewijs, de frames van uw code in haar stacktrace inbegrepen. **View Exception Group** opent de uitzondering, en bij de ontbrekende stacktraces van een service opent **Openen in Uitzonderingen** haar niet-opgeloste uitzonderingen van de afgelopen dag.
- **Uitzonderingen → AI → Activiteit** toont elk onderzoek en elke pull request, nieuwste eerst, met hoe elk ervoor staat en wat elk onderzoek vond. Een pull request zegt hoe de taak ervan nu in Code staat: een fix die na een mislukking met Opnieuw proberen nog eens is gevraagd, staat niet langer als mislukt en noemt de pull request die hij opende.
- De pull request zegt waarom hij werd geopend, met een link naar zijn bevinding. Die van een nieuwe of stijgende uitzondering linkt ook naar de uitzondering en staat op haar pagina **Oplossen met AI**. In Code noemt zijn taak de uitzondering die ze verhelpt, of de bevinding waar ze vandaan kwam.

## Inzichten in uitzonderingen

Het tabblad **Inzichten** telt uw uitzonderingen onder **Niet opgelost**, **Opgelost** en **Gearchiveerd** en uw oplospercentage, en toont de vaakst voorkomende uitzonderingen, de services die ze treffen en de uitzonderingen die het laatst gezien zijn.

**Wat is er nieuw** bovenaan het tabblad vraagt OneUptime AI, met **Samenvatten met OneUptime AI**, de uitzonderingen samen te vatten die in de laatste 24 uur voor het eerst gezien zijn en de uitzonderingen die terugkwamen nadat ze opgelost waren: een paar zinnen over allemaal, daarna elk in één regel, de dringendste eerst, met een link naar de uitzondering. De samenvatting wordt geschreven wanneer u erom vraagt en bewaard tot de volgende keer dat er een uitzondering optreedt, dus opnieuw vragen kost niets; hij gebruikt de AI-tegoeden van het project en wordt niet aangeboden zolang **AI inschakelen** uit staat.

## Problemen oplossen

:::details Een uitzondering die ik net gooide, staat niet in de lijst
Controleer eerst de weergave: **Problemen** verbergt gebruikersfouten en verwachte weigeringen, kies dus **Alle**. Vergroot daarna het tijdsbereik en controleer of de uitzondering op een span is vastgelegd, of in een logboek met een stacktrace.
:::

:::details Eén fout verschijnt als meerdere uitzonderingen
De vingerafdruk bevat het bericht en de stacktrace. Verschillen die, bijvoorbeeld als een bericht een kort getal of een naam bevat die bij elke aanroep verandert, dan is elke variant een eigen uitzondering. Nieuwe uitzonderingen worden in plaats daarvan gegroepeerd op de functies van uw eigen code, of op een bericht zonder kaart-, Social Security- en telefoonnummers, dus dit geldt vooral voor eerder vastgelegde uitzonderingen; voeg er twee die dezelfde bug zijn samen via **Vergelijkbare uitzonderingen**. Een scrub-regel splitst geen uitzondering: die wordt gegroepeerd op wat ze vóór de regels zei. Een uitzondering uit logboeken die een regel in een eerdere versie van OneUptime in tweeën splitste, blijft gesplitst. Zodra er een nieuw voorval binnenkomt, zijn beide in de lijst met uitzonderingen gemarkeerd als **Afgesplitst**, en de pagina van elk noemt de andere: daar maakt **Uitzonderingen samenvoegen** er weer één van, zonder OneUptime AI. De oudste van de twee blijft behouden, en **Splitsen** maakt het ongedaan.

Zet **Door een scrub-regel afgesplitst** naast **Aan mij toegewezen** aan om alleen die paren te tonen: elk paar staat dan één keer in de lijst, met de uitzondering die de regel heeft afgesplitst, en de grafiek en de aantallen in de zijbalk tellen alleen die uitzonderingen. De knop verschijnt zolang het project nog een paar heeft om samen te voegen, met het aantal daarvan dat de lijst bevat in haar status, haar tijdsbereik en haar filters, en opgeslagen weergaven en links houden hem vast.

Als OneUptime niet kan lezen bij welke uitzondering een voorval hoort, probeert het opnieuw en telt het het voorval zodra het kan: het maakt nooit een tweede uitzondering voor een fout die het al heeft. Een uitzondering die een eerdere versie van OneUptime zo twee keer maakte, waarbij de tweede alarmeerde als een nieuwe uitzondering, wordt bij haar volgende voorval weer met de eerste samengevoegd, of na een upgrade als haar fout nooit meer optreedt: de oudste blijft behouden, niets alarmeert, en **Splitsen** maakt het ongedaan. Een paar waarvan OneUptime niet kan bewijzen dat het één fout is, zoals een paar waarvan een scrub-regel de tekst heeft gewijzigd, blijft twee uitzonderingen: voeg ze samen via **Vergelijkbare uitzonderingen**.
:::

:::details De vingerafdruk van een uitzondering is veranderd
Als een scrub-regel een deel verbergt van waaruit de vingerafdruk van een uitzondering is gemaakt, zoals een kaartnummer in het bericht, kan iedereen die de uitzondering leest gissingen naar de verborgen waarde hashen en met de vingerafdruk vergelijken. Daarom zet OneUptime de uitzondering bij het volgende voorval dat de regel verandert over naar een vingerafdruk met een sleutel van uw project. Het blijft dezelfde uitzondering, met haar status, toegewezene, geschiedenis en tellingen. De eerder vastgelegde voorvallen houden de oude vingerafdruk tot hun bewaartermijn afloopt, en de pagina van de uitzondering toont ze nog steeds; daarna wordt de oude vingerafdruk verwijderd. Een waarde die OneUptime weglaat voordat de vingerafdruk wordt gemaakt, zoals een e-mailadres, verandert niets. Een uitzondering van een Java-programma die een eerdere versie van OneUptime groepeerde op een klasse die de JVM tijdens het draaien maakt, zoals `$Proxy45`, wordt bij haar volgende voorval op dezelfde manier verplaatst: zulke namen zijn na elke herstart anders en tellen daarom niet meer mee.
:::

:::details Een opgeloste uitzondering komt steeds terug
Een nieuw voorval heropent een opgeloste uitzondering met opzet: de fout treedt nog steeds op. Controleer of de oplossing de release heeft bereikt die haar meldt, of archiveer de uitzondering als u er niet meer van wilt horen. Blijven oude pods van de release haar tijdens een uitrol melden, gebruik dan **Oplossen in volgende release**.
:::

## Volgende stappen

:::cards
- [Uitzonderingen-monitor](/docs/monitor/exceptions-monitor): Een melding krijgen als uitzonderingen sterk toenemen.
- [Source maps](/docs/telemetry/source-maps): Leesbare stacktraces voor browsercode.
- [Code](/docs/ai/ai-agent): Hoe AI code verbetert en pull requests opent.
- [Traceverkenner](/docs/telemetry/traces-explorer): Het verzoek zien waarin een uitzondering optrad.
:::
