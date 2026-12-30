# Waarschuwingsepisoden en groeperingsregels

Als een database uitvalt, kunnen twintig monitors binnen enkele minuten twintig waarschuwingen aanmaken. Een episode brengt ze samen in één record dat je team in één keer bevestigt en oplost, en een groeperingsregel bepaalt welke waarschuwingen erin horen. Deze pagina laat zien hoe groeperen werkt, hoe je een regel instelt en hoe een episode zich gedraagt zodra ze open is.

:::cards
- [Hoe groeperen werkt](#hoe-groeperen-werkt): Regels, groeperingssleutels en tijdvensters.
- [Een groeperingsregel maken](#een-groeperingsregel-maken): Vanuit een sjabloon met één klik, of je eigen regel.
- [Hoe een episode zich gedraagt](#hoe-een-episode-zich-gedraagt): Haar ernst, haar statussen en wanneer ze wordt opgelost.
- [Wie een episode oproept](#wie-een-episode-oproept): Het bereikbaarheidsbeleid van de regel en dat van de waarschuwingen zelf.
:::

## Hoe groeperen werkt

Groeperen gebeurt één keer voor elke nieuwe waarschuwing, direct nadat haar bereikbaarheidsbeleid heeft gedraaid. De waarschuwing wordt getoetst aan je ingeschakelde groeperingsregels, van boven naar beneden in de lijst, en de eerste regel die overeenkomt, bepaalt haar episode. Een waarschuwing waarop geen regel overeenkomt, blijft op zichzelf.

```mermaid title="Waar een nieuwe waarschuwing heen gaat"
flowchart TB
    alert["Nieuwe waarschuwing"] --> rule["De eerste regel<br/>die overeenkomt"]
    rule --> open(["Heeft een open episode<br/>haar sleutel?"])
    open -->|Ja| join["Voegt zich erbij"]
    open -->|Nee| reopen(["Een opgeloste binnen<br/>het heropenvenster?"])
    reopen -->|Ja| reopened["Heropent die"]
    reopen -->|Nee| enough(["Genoeg overeenkomende<br/>waarschuwingen lopend?"])
    enough -->|Ja| created["Opent een nieuwe episode<br/>met ze allemaal"]
    enough -->|Nog niet| waits["Wacht in haar eentje"]
```

- **De voorwaarden van de regel** bepalen op welke waarschuwingen ze van toepassing is. Een regel zonder voorwaarden geldt voor elke nieuwe waarschuwing.
- **De groeperingssleutel** bepaalt welke waarschuwingen een episode delen: die met dezelfde monitor, dezelfde getroffen bron, dezelfde ernst, dezelfde titel, die bij services die elkaar aanroepen op de servicekaart, of welke combinatie de regel ook gebruikt. Een regel die op niets groepeert, plaatst elke waarschuwing waarop ze overeenkomt in één episode.
- **Het tijdvenster** bepaalt hoe lang een episode waarschuwingen blijft opnemen. Staat het aan, dan voegt een waarschuwing zich alleen bij als ze binnen het venster na de laatste waarschuwing van de episode binnenkomt. Staat het uit, dan blijven overeenkomende waarschuwingen zich aansluiten tot de episode is opgelost.
- **Wachten op meer waarschuwingen** bepaalt wanneer een nieuwe episode wordt geopend. Staat het uit, waarmee een nieuwe regel begint, dan opent de eerste overeenkomende waarschuwing er een. Staat het aan, dan wacht een waarschuwing in haar eentje tot er zoveel overeenkomende waarschuwingen van haar groep lopen als je hebt ingesteld, en dan opent er één episode met ze allemaal. Zie [Een episode alleen voor meerdere waarschuwingen openen](#een-episode-alleen-voor-meerdere-waarschuwingen-openen).

Groeperen gebeurt wanneer een waarschuwing wordt aangemaakt. Een regel die je vandaag toevoegt, groepeert de waarschuwingen die daarna worden aangemaakt; de bestaande worden niet opnieuw gegroepeerd.

> [!NOTE]
> Een waarschuwing die al bevestigd wordt aangemaakt, kan zich bij een open episode voegen maar opent er nooit een, en een waarschuwing die opgelost wordt aangemaakt, wordt helemaal niet gegroepeerd. Zie [Al bevestigd of opgelost aangemaakt](/docs/alerts/index#al-bevestigd-of-opgelost-aangemaakt).

## Een groeperingsregel maken

Ga naar **Waarschuwingen → Regels → Groeperingsregels**. De sectie **Regels** van het zijmenu begint ingeklapt, dus klap haar eerst uit.

### Beginnen vanuit een sjabloon

Een project zonder groeperingsregels ziet zeven kant-en-klare regels in plaats van een lege lijst; zodra je regels hebt, opent **Maken op basis van sjabloon** op de kaart ze. **Regel toevoegen** slaat er een op met één klik, ingeschakeld, aan het einde van de lijst en geldend voor elke nieuwe waarschuwing. Bewerk haar daarna zoals elke andere regel.

| Sjabloon                                             | Groepeert                                                                 | Tijdvenster |
| ---------------------------------------------------- | ------------------------------------------------------------------------- | ----------- |
| **Waarschuwingen van dezelfde monitor groeperen**    | Eén episode per monitor                                                   | 30 minuten  |
| **Groepeer waarschuwingen op dezelfde getroffen bron** | Eén episode per getroffen bron, ook over monitoren heen | 30 minuten  |
| **Waarschuwingen groeperen die tegelijk gebeuren**   | Eén gedeelde episode, welke monitor ook                                   | 10 minuten  |
| **Waarschuwingen van verbonden services groeperen** | Eén episode voor services die elkaar aanroepen op de servicekaart | 30 minuten  |
| **Waarschuwingen groeperen op ernst**                | Eén episode per ernstniveau                                               | 30 minuten  |
| **Herhalingen van dezelfde waarschuwing groeperen**  | Eén episode per waarschuwingstitel, zonder te letten op cijfers en hoofdletters | 1 uur  |
| **Flapperende waarschuwingen samenvoegen** | Eén episode per monitor met flapperdetectie, afkoeltijd en onderdrukking van losse waarschuwingsmeldingen | 30 minuten |

### Je eigen regel maken

:::steps
#### Kiezen hoe je groepeert

Klik op **Aangepaste regel maken** onder de sjablonen, of op **Groeperingsregel voor waarschuwingen maken** op de kaart zodra je regels hebt. In de stap **Groepering** stelt **Waarschuwingen groeperen op** één vraag: **Monitor**, **Getroffen bron**, **Alles samen**, **Verbonden services**, **Ernst**, **Titel** of **Aangepast**. De **Naam** volgt je antwoord tot je zelf een naam typt.

#### Het tijdvenster instellen

**Alleen waarschuwingen groeperen die kort na elkaar binnenkomen** staat aan, met een venster van 30 minuten. Wijzig de minuten, of zet het uit om één episode open te houden tot ze is opgelost.

#### Velden combineren, voor Aangepast

**Aangepast** voegt een stap **Groeperen op** toe met acht schakelaars: **Groeperen op monitor**, **Groeperen op ernst van waarschuwing**, **Groeperen op titel van waarschuwing**, **Groeperen op waarschuwingslabels**, **Groeperen op monitorlabels**, **Groeperen op verbonden services**, **Groeperen op getroffen bron** en **Groeperen op waarschuwingsreeks**. Labels groeperen op hun exacte set.

#### Afbakenen

Bij **Welke waarschuwingen** groepeert **Alle waarschuwingen**, waar een nieuwe regel mee begint, elke nieuwe waarschuwing. Om de regel in te perken, kies **Alleen waarschuwingen die aan de voorwaarden voldoen** en voeg voorwaarden toe op monitors, ernstniveaus, labels, titels en beschrijvingen. Klik daarna op **Groeperingsregel voor waarschuwingen maken**.
:::

Al het andere wat een regel kan doen, staat ingeklapt onder **Meer velden** aan het einde van de stap **Groepering**, in drie groepen. Ingeklapt noemt de kop wat erin staat en zegt waarop elke instelling staat die de regel gebruikt, zodat het bewerken van een regel nooit verbergt wat ze doet.

| Groep                                | Instellingen                                                                                               |
| ------------------------------------ | ---------------------------------------------------------------------------------------------------------- |
| **Bereikbaarheid en eigenaarschap**  | **Bereikbaarheidsbeleid** dat draait wanneer de regel een episode opent, en **Episode-eigenaren**, **Meld op de episode in plaats van elke waarschuwing**.         |
| **Episodelevenscyclus**              | **Wachten op meer waarschuwingen**, een schakelaar met een aantal, dan **Recent opgeloste episodes heropenen**, **Wachten voordat een episode wordt opgelost** en **Stille episodes oplossen**, **Flapperen detecteren en dempen**, elk een schakelaar met zijn minuten. |
| **Details**                          | De **Beschrijving** van de regel, het **Episodetitelsjabloon**, het **Episodebeschrijvingssjabloon** en **Episodelabels**. |

Regels worden van boven naar beneden in de lijst gecontroleerd, en de eerste overeenkomst wint: sleep een regel om haar plek te wijzigen. Zet specifieke regels boven brede. De kolom **Groepering** in de lijst zegt in één zin wat elke regel doet, zoals "Eén episode per monitor".

### Een episode alleen voor meerdere waarschuwingen openen

**Wachten op meer waarschuwingen**, onder **Episodelevenscyclus**, houdt een losse waarschuwing buiten een episode. Zet het aan en geef aan hoeveel: **Een episode openen zodra 3 overeenkomende waarschuwingen lopen**, van 2 tot 100.

- **Tot dan wacht elke waarschuwing in haar eentje.** Een waarschuwing die geen open episode van haar groep vindt om zich bij te voegen, en geen opgeloste om te heropenen, opent niets en voert alleen haar eigen bereikbaarheidsbeleid uit, zoals een waarschuwing waarop geen regel overeenkomt.
- **Dan opent één episode met ze allemaal.** De waarschuwing waarmee het aantal is bereikt, opent de episode met elke waarschuwing die wachtte. De episode neemt haar titel, monitor en ernst over van de eerste daarvan en stijgt naar de hoogste ernst, en de waarschuwingen daarna voegen zich er zoals gewoonlijk bij.
- **Alleen lopende waarschuwingen tellen.** Een waarschuwing die intussen is opgelost, is voorbij, dus een monitor die steeds uitvalt en herstelt, opent nooit uit zichzelf een episode. Zolang **Alleen waarschuwingen groeperen die kort na elkaar binnenkomen** aanstaat, moeten de waarschuwingen bovendien binnen het venster daarvan na elkaar zijn binnengekomen.
- **Het telt per groep.** Met **Alles samen** tellen alle overeenkomende waarschuwingen, dus opent er alleen een episode bij een storing die meerdere monitors tegelijk laat afgaan. Met **Monitor** opent de episode van een monitor zodra die monitor meerdere lopende waarschuwingen heeft.

De kolom **Groepering** in de lijst zegt "Opent een episode zodra 3 overeenkomende waarschuwingen lopen". Via de API en Terraform heet het `enableMinimumAlertCount` en `minimumAlertCount`.

### Waarschuwingen van verbonden services groeperen

Als een service uitvalt, beginnen de services die hem aanroepen ook te falen, en elk geeft een waarschuwing op zijn eigen monitor. **Verbonden services** zet die waarschuwingen in één episode, met de [servicekaart](/docs/telemetry/topology) die OneUptime uit je traces tekent.

- De services van een waarschuwing zijn de services die eraan gekoppeld zijn onder **Getroffen resources**, en de services die aan haar monitor gekoppeld zijn.
- Een waarschuwing komt in een open episode van de regel als een van haar services een service van een waarschuwing in die episode is, die aanroept of erdoor wordt aangeroepen, zodat een storing die zich verspreidt in één episode blijft.
- Verbonden betekent één aanroep verwijderd: twee services die alleen dezelfde database of externe API aanroepen, zijn niet verbonden, anders zou een afhankelijkheid die de helft van je services aanroept elke waarschuwing in één episode zetten.
- Een waarschuwing zonder service wordt per monitor gegroepeerd, zoals **Monitor** groepeert.

Een aanroep die 30 dagen niet is gezien, verdwijnt van de servicekaart, en daarmee de verbinding. De kolom **Groepering** in de lijst zegt "Waarschuwingen van verbonden services delen één episode". Via de API en Terraform heet het `groupByConnectedServices`.

## Titels van episodes

Zonder sjabloon krijgt een episode de naam van de monitor van haar eerste waarschuwing, of de eerste 50 tekens van de titel van de waarschuwing als die geen monitor heeft. Met een **Episodetitelsjabloon** of een **Episodebeschrijvingssjabloon** worden deze variabelen ingevuld. Typ `{{` in een van beide velden om er een te kiezen.

| Variabele              | Ingevuld met                                                                                    |
| ---------------------- | ----------------------------------------------------------------------------------------------- |
| `{{alertTitle}}`       | De titel van de eerste waarschuwing.                                                            |
| `{{alertDescription}}` | De beschrijving van de eerste waarschuwing.                                                     |
| `{{alertSeverity}}`    | De ernst van de eerste waarschuwing.                                                            |
| `{{monitorName}}`      | De naam van de monitor van de eerste waarschuwing.                                              |
| `{{alertCount}}`       | Hoeveel waarschuwingen de episode bevat, opnieuw geschreven als waarschuwingen erbij komen of vertrekken. |

Een variabele waarvoor de eerste waarschuwing geen waarde heeft, of een die niet in deze lijst staat, wordt weggelaten. Is de eerste waarschuwing privé, dan tonen `{{alertTitle}}` en `{{alertDescription}}` "Private alert", omdat de episode niet privé is. Een beschrijving blijft volledig bewaard, hoe lang ook, en een titel van meer dan 500 tekens wordt ingekort zodat hij past en eindigt op "…". Past een regel bij een waarschuwing maar kan hij er geen episode voor openen, dan toont de feed van de waarschuwing **Episode niet geopend** met de reden, en kun je de waarschuwing vanuit de lijst met waarschuwingen aan een episode toevoegen.

## Hoe een episode zich gedraagt

Een episode doorloopt je waarschuwingsstatussen, dezelfde lijst die waarschuwingen gebruiken, en heeft haar eigen eigenaren, notities, hoofdoorzaak en herstelnotities.

- **Haar ernst stijgt met haar waarschuwingen.** Ze begint met de ernst van haar eerste waarschuwing, en neemt de ernst over van elke ernstigere waarschuwing die zich erbij voegt, waarbij "ernstiger" betekent: hoger in **Waarschuwingen → Instellingen → Statussen en ernst → Ernst van waarschuwing**.
- **Haar status beweegt haar waarschuwingen.** Bevestig of los een episode op, of zet haar in een eigen status, en elke waarschuwing erin beweegt mee, behalve een waarschuwing die al in die status of erna staat. De verplaatsing van elke waarschuwing staat in haar eigen tijdlijn en feed. In Slack en Microsoft Teams zegt de statuswijziging van de episode zelf hoeveel van haar waarschuwingen meebewogen: één bericht, niet één per waarschuwing. Een waarschuwing met een eigen kanaal hoort daar ook van haar verplaatsing, zoals wanneer ze op zichzelf beweegt. Een kanaal waarin je waarschuwingsregels plaatsen en dat niets van de episode hoort, hoort één keer van de waarschuwingen die ze verplaatste, in één bericht dat ze noemt.
- **Ze lost zichzelf op** zodra elke waarschuwing erin is opgelost. **Wachten voordat een episode wordt opgelost** houdt haar eerst zoveel minuten open, voor het geval een waarschuwing terugkomt. Ze bevestigt zichzelf ook zodra elke waarschuwing erin is bevestigd of opgelost, waardoor het oproepbeleid stopt.
- **Ze kan heropenen.** Met **Recent opgeloste episodes heropenen** aan heropent een overeenkomende waarschuwing die binnen de minuten na het oplossen van de episode binnenkomt die episode, in plaats van een nieuwe te openen. Dit is de enige stap terug omhoog in de lijst van statussen, en de waarschuwingen van de episode worden niet heropend. Haar bereikbaarheidsbeleid wordt dan opnieuw uitgevoerd, zoals bij een nieuwe episode, tenzij ze flappert.
- **Waarschuwingen die erbij komen, worden samen gemeld.** De waarschuwingen die een groeperingsregel in de 10 seconden nadat er een bij is gekomen aan de episode toevoegt, worden genoemd in één item in haar feed, gedateerd op het moment dat de eerste ervan erbij kwam, en dat item wordt één keer in het Slack- of Microsoft Teams-kanaal van de episode geplaatst. Een storm van duizend waarschuwingen is één bericht, geen duizend. Waarschuwingen die je zelf toevoegt, of via de API of een workflow, worden geplaatst zodra je ze toevoegt.
- **Haar oproepen gaan voor.** De regels en oproepen van een nieuwe episode worden meteen uitgevoerd, op de server die haar opende. Haar Slack- en Microsoft Teams-kanalen en haar bericht **Episode aangemaakt** worden daarna uitgevoerd in een achtergrondtaak, en elke worker voert een vast aantal van deze taken tegelijk uit (`RECORD_CREATED_FOLLOW_UP_CONCURRENCY`, standaard 20): in een storm van waarschuwingen wachten ze op hun beurt in de wachtrij, en oproepen wachten daar nooit. Een episode die is opgelost voordat haar taak wordt uitgevoerd, krijgt geen eigen kanaal; haar bericht **Episode aangemaakt** gaat nog steeds naar de kanalen die je regels noemen. Stopt die server halverwege (een deploy of een crash), dan neemt de taak het ongeveer een minuut later over. Die voert elke stap uit die niet af was, en een beleid dat al heeft opgeroepen, roept niet opnieuw op.

> [!WARNING]
> **Stille episodes oplossen** lost een episode op wanneer er gedurende de ingestelde minuten geen nieuwe waarschuwing bij is gekomen, en lost ook elke waarschuwing op die er nog open in staat. Gebruik het voor ruis waarvan je zeker weet dat ze geen antwoord nodig heeft.

## Wie een episode oproept

Een nieuwe waarschuwing wordt eerst gegroepeerd. Haar eigen bereikbaarheidsbeleid draait direct daarna, of ze zich nu bij een episode voegt of niet. Een episode voegt haar eigen beleid toe:

```mermaid title="Een waarschuwing die een episode opent, roept twee keer op; een die zich aansluit, één keer"
flowchart TB
    alert["Nieuwe waarschuwing"] --> grouped{"Groepering"}
    grouped -->|"Opent een episode"| ep["Het beleid van<br/>de episode draait"]
    grouped -->|"Sluit aan bij een episode"| own["Het eigen beleid van<br/>de waarschuwing draait"]
    ep --> own
```

- **Een nieuwe episode** voert het **Bereikbaarheidsbeleid** van de regel uit, plus dat van elke overeenkomende regel op het tabblad **Episoderegels** van **Waarschuwingen → Regels → Bereikbaarheidsregels**.
- **Een waarschuwing die zich bij een open episode voegt,** voert alleen haar eigen beleid uit. Dat van de episode draait niet opnieuw. Staat **Meld op de episode in plaats van elke waarschuwing** aan, dan voeren noch deze waarschuwing noch de waarschuwing die de episode opende hun eigen beleid uit: alleen de episode roept op.
- **Een waarschuwing die op meer waarschuwingen wacht,** voert ook alleen haar eigen beleid uit. Staat **Wachten op meer waarschuwingen** aan en is het beleid van de regel het enige dat oproept, dan roept een losse waarschuwing niemand op tot er genoeg van lopen.
- **Wie de oproep van een episode beantwoordt,** bevestigt de episode, en daarmee elke waarschuwing erin.

> [!TIP]
> Om één keer per probleem op te roepen in plaats van één keer per waarschuwing, zet je het bereikbaarheidsbeleid op je groeperingsregels en laat je het weg bij de waarschuwingen: uit de criteria van de monitor, het aanmaakformulier en je bereikbaarheidsregels voor waarschuwingen.

Ook de eigenaren van de episode horen ervan: **Waarschuwingsepisode aangemaakt**, **Status van waarschuwingsepisode gewijzigd** en **Waarschuwing toegevoegd aan waarschuwingsepisode** staan standaard aan per e-mail, onder **Gebruikersinstellingen → Meldingsinstellingen**, op het tabblad **Waarschuwingen**. De **Episode-eigenaren** van de regel worden eigenaar van elke episode die ze opent, en worden ingelicht zoals elke andere eigenaar. Ze worden toegevoegd voordat Slack en Microsoft Teams van de episode horen, zodat een meldingsregel die vraagt wie eigenaar is van een episode, haar aanmaakbericht plaatst.

## Een episode met de hand aanmaken

:::steps
### Het formulier openen

Ga naar **Waarschuwingen → Alle episodes** en klik op **Episode aanmaken**. Het formulier **Nieuwe waarschuwingsepisode aanmaken** opent.

### De episode beschrijven

Vul bij **Episodedetails** de **Titel** in en, als je wilt, een **Ernst van waarschuwing** en een **Beschrijving**. **Initiële status** en **Labels** wachten onder **Meer velden**.

### Kiezen wie wordt opgeroepen en wie eigenaar is

Kies bij **Bereikbaarheid en eigenaren** een **Bereikbaarheidsbeleid** dat draait wanneer de episode wordt aangemaakt, en haar **Eigenaren**. Klik daarna op **Episode aanmaken**.

Elk team waarvan je lid bent, is onder **Eigenaren** één klik verwijderd, en de samenvatting noemt de eigenaarsregels die er meer zullen toevoegen. De eigenaren die je kiest, die van de eigenaarsregels en de labels van overeenkomende labelregels worden toegevoegd voordat Slack en Microsoft Teams van de episode horen, zodat een meldingsregel die vraagt wie eigenaar is van een episode, of welke labels ze heeft, haar ook plaatst.

### De waarschuwingen toevoegen

Open de pagina **Lidwaarschuwingen** van de episode, klik op **Waarschuwingen toevoegen** en vink de waarschuwingen aan die erbij horen, zoveel als u tegelijk nodig hebt. Wilt u liever bij de waarschuwingen beginnen, selecteer ze dan in de lijst **Waarschuwingen** en kies **Aan nieuwe episode toevoegen** onder **Bulkacties** (zie [Episodes](/docs/incidents/episodes)).
:::

Een episode die je zelf aanmaakt, heeft geen groeperingsregel, dus toont de lijst haar **Groeperingsregel** als **Handmatig**, en geen levenscyclusinstelling is erop van toepassing. Ze lost zichzelf nog steeds op zodra elke waarschuwing erin is opgelost.

## Wat elke pagina van een episode toont

| Sectie in het zijmenu | Pagina's                                                                    |
| --------------------- | --------------------------------------------------------------------------- |
| **Overzicht** | **Overzicht**, **Statustijdlijn**, **Lidwaarschuwingen**, **Eigenaren** |
| **Onderzoek** | **Beschrijving**, **Hoofdoorzaak**, **Herstel**, **Privénotities** |
| **Ontwikkelaars** | **Terraform**, **Crossplane**, **API**, **CLI**, **AI-assistenten** |
| **Geavanceerd** | **Auditlogboeken**, **Episode verwijderen** |

**Ontwikkelaars** en **Geavanceerd** beginnen ingeklapt. Op het **Overzicht** noemt de kop de **Eigenaren** van de episode, teams eerst, en zegt onder elk van je statussen wanneer de episode die bereikte en wie haar daarheen bracht — **Automatisch** onder de eerste, als een groeperingsregel haar opende. De kaart **Wat er gebeurde** opent de pagina — de beschrijving van de episode en haar **Hoofdoorzaak** — dan **Waarschuwingen in deze episode** en de **Episodefeed**, naast de kaart **Episodedetails**: haar nummer, aantal waarschuwingen, groeperingsregel en bereikbaarheidsbeleid. De kop heeft **Bevestigen** en **Oplossen**, en **Markeren als {{state}}** voor je eigen statussen, net als die van een waarschuwing.

De pagina **Hoofdoorzaak** toont naast de hoofdoorzaak de metrieken achter de episode: die van de eerste waarschuwing, de vroegst aangemaakte, zoals de telemetriekaart van het **Overzicht** ze toont, rond het begin van de episode en met de momenten ervan gemarkeerd, zodat u ze over elk bereik rond de episode kunt lezen terwijl u opschrijft waarom ze gebeurde. Heeft die waarschuwing geen momentopname van een metriekcontrole bewaard (een waarschuwing die met de hand op een metriekmonitor is gemaakt, bijvoorbeeld), dan toont de pagina de metrieken van die monitor zoals de monitor ze nu leest, en zegt dat.

**Waarschuwingen → Actieve episodes** toont de episodes die nog niet zijn opgelost, en de badge ernaast telt ze.

## Probleemoplossing

:::details Een nieuwe waarschuwing voegde zich niet bij de episode die ik verwachtte
Controleer in deze volgorde: de regel is ingeschakeld; geen regel erboven kwam eerder overeen met de waarschuwing; de waarschuwing voldoet aan de voorwaarden van de regel; ze heeft dezelfde groeperingssleutel als de waarschuwingen van de episode, zoals dezelfde monitor; en, met het tijdvenster aan, ze kwam binnen het venster na de laatste waarschuwing van de episode binnen. Een waarschuwing die al bevestigd wordt aangemaakt, opent nooit een episode, en een die opgelost wordt aangemaakt, wordt nooit gegroepeerd.
:::

:::details We werden twee keer opgeroepen voor één probleem
Het eigen bereikbaarheidsbeleid van de waarschuwing draaide, en het beleid van de nieuwe episode draaide ook. Houd het beleid op de groeperingsregel, en haal het uit de criteria, het formulier of de bereikbaarheidsregels van de waarschuwing.
:::

:::details Een episode werd vanzelf opgelost
Elke waarschuwing erin was opgelost, dus werd de episode opgelost zodra haar wachttijd voorbij was. Staat **Stille episodes oplossen** aan, dan lost het ook een episode op die zo lang geen nieuwe waarschuwing kreeg.
:::

## Volgende stappen

:::cards
- [Waarschuwingsregels en instellingen](/docs/alerts/settings): De andere regels die op nieuwe waarschuwingen en episodes werken.
- [Waarschuwingsstatussen en ernstniveaus](/docs/alerts/states-and-severities): De statussen die een episode doorloopt.
- [Escalatieregels](/docs/on-call/escalation-rules): Hoe het beleid dat een episode uitvoert mensen oproept.
- [Incidentinstellingen en automatisering](/docs/incidents/settings): Groeperingsregels voor incidenten.
:::
