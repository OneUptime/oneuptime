# Waarschuwingen – Overzicht

Een waarschuwing wijst je team op een probleem dat bekeken moet worden voordat je gebruikers het merken: een schijf die volloopt, een certificaat dat bijna verloopt, een foutpercentage dat langzaam stijgt. Een waarschuwing kan wie dienst heeft oproepen en haar eigenaren op de hoogte brengen, maar verschijnt nooit op een statuspagina en informeert nooit je abonnees. Deze pagina legt uit waar waarschuwingen vandaan komen, waar ze in het dashboard staan en hoe je team ermee werkt. Twijfel je of een probleem een waarschuwing of een incident is? [Welke gebruik ik?](/docs/introduction/which-one#incident-waarschuwing-of-een-ander-soort-probleem) zet ze naast elkaar.

:::cards
- [Waarschuwingen en incidenten](#waarschuwingen-en-incidenten): Wat een probleem moet zijn, en hoe de twee samenhangen.
- [Waar waarschuwingen vandaan komen](#waar-waarschuwingen-vandaan-komen): Monitoren, SLO's, chat, AI vragen, de API of met de hand.
- [Een waarschuwing met de hand aanmaken](#een-waarschuwing-met-de-hand-aanmaken): Twee stappen in het dashboard.
- [Op een waarschuwing reageren](#op-een-waarschuwing-reageren): Bevestig haar, los haar op of meld een incident.
:::

## Hoe het werkt

De meeste waarschuwingen worden aangemaakt door een monitor waarvan de criteria overeenkomen. Andere komen van een SLO die zijn foutbudget verbruikt, een beveiligingsregel, een oproep vanuit Slack of Microsoft Teams, AI vragen, of een persoon. Hoe ze ook binnenkomt, een waarschuwing is altijd hetzelfde record, en dezelfde regels draaien erop.

```mermaid title="Van een signaal naar de mensen die het oppakken"
flowchart TB
    sources["Monitoren, SLO's, chat,<br/>de API of een persoon"] --> alert["Nieuwe waarschuwing"]
    alert --> rules["De regels draaien"]
    rules --> people["Dienst opgeroepen,<br/>eigenaren ingelicht"]
    rules --> episode["Gegroepeerd in<br/>een episode"]
```

- **Regels geven haar vorm.** Privacy-, eigenaars-, label- en bereikbaarheidsregels draaien zodra een waarschuwing wordt aangemaakt, en runbook-regels starten de procedures die overeenkomen. Zie [Waarschuwingsregels en instellingen](/docs/alerts/settings).
- **Bereikbaarheidsbeleid roept mensen op.** Het beleid dat de waarschuwing noemt, plus het beleid dat haar bereikbaarheidsregels toevoegen, roept zijn mensen op totdat iemand de waarschuwing bevestigt.
- **Episodes bundelen de ruis.** Een groeperingsregel brengt samenhangende waarschuwingen onder in één episode, zodat twintig waarschuwingen van één storing één ding zijn om af te handelen. Zie [Waarschuwingsepisoden en groeperingsregels](/docs/alerts/episodes).

## Waarschuwingen en incidenten

Beide leggen een probleem vast, en beide kunnen wie dienst heeft oproepen. Het verschil is wie het probleem treft.

|                              | Waarschuwing                                           | Incident                                          |
| ---------------------------- | ------------------------------------------------------ | ------------------------------------------------- |
| **Wat het is**               | Een probleem dat je team moet bekijken voordat gebruikers er last van hebben | Een probleem dat je gebruikers treft, zoals een storing |
| **Op statuspagina's**        | Nooit                                                  | Kan verschijnen en informeert abonnees            |
| **Notities**                 | Privénotities, alleen voor wie de waarschuwing kan zien                     | Openbare notities voor klanten, en privénotities  |
| **Beginstatussen**           | **Geïdentificeerd**, **Bevestigd**, **Opgelost**            | **Geïdentificeerd**, **Bevestigd**, **Opgelost**       |
| **Beginernstniveaus**        | **Hoog**, **Laag**                                      | Critical Incident, Major Incident, Minor Incident |
| **Nummers in een nieuw project** | `ALT-42`, en `AE-42` voor episodes                 | `INC-42`, en `IE-42` voor episodes                |

Maak een waarschuwing aan wanneer je team moet kijken voordat iemand buiten het team iets merkt, en meld een incident wanneer gebruikers worden getroffen. Blijkt een waarschuwing deel van een storing te zijn, meld dan een incident vanuit de waarschuwing, of koppel haar aan het incident waar ze bij hoort: zie [Gekoppelde waarschuwingen](/docs/incidents/linked-alerts).

## Waar waarschuwingen vandaan komen

- **De criteria van een monitor.** Zet onder de **Acties** van een criterium **Wanneer filters overeenkomen, maak een waarschuwing aan.** aan en vul de waarschuwing in die het aanmaakt: **Waarschuwingstitel** en **Ernst**, dan, elk ingeklapt, **Beschrijving**, **Eigendom & labels**, **Bereikbaarheid** en **Meer velden**, met daarin **Waarschuwing automatisch oplossen**, **Privéwaarschuwing** en **Herstelnotities**. Een criterium houdt één open waarschuwing tegelijk aan, één per reeks bij een monitor die op een veld groepeert, en **Waarschuwing automatisch oplossen** lost haar op zodra het criterium niet meer overeenkomt. Zie [Een monitor maken](/docs/monitor/create-monitor) en [Incident- en waarschuwingstemplates](/docs/monitor/incident-alert-templating).
- **Met de hand.** Klik op **Waarschuwing maken** in de lijst met waarschuwingen, of op het tabblad **Waarschuwingen** van een monitor, host, netwerkapparaat of andere resource, dat die resource voor je kiest. Zie [Een waarschuwing met de hand aanmaken](#een-waarschuwing-met-de-hand-aanmaken).
- **AI vragen.** Vraag in [AI vragen](/docs/ai/ask-ai) om een waarschuwing: het maakt die als jou aan, gekoppeld aan de resource op wiens pagina je het vroeg, zoals die van een host. Om een probleem vast te leggen dat iemand al afhandelt, of dat al voorbij is, vraag je haar al bevestigd of opgelost: ze begint in die status en roept niemand op. Zie [Al bevestigd of opgelost aangemaakt](#al-bevestigd-of-opgelost-aangemaakt).
- **De verbruikssnelheid van een SLO.** Een regel voor de verbruikssnelheid kan een waarschuwing aanmaken wanneer een SLO zijn foutbudget te snel verbruikt. Zie [Waarschuwingen en incidenten voor verbruikssnelheid](/docs/slo/burn-rate-alerts).
- **Netwerklocaties en beveiligingsgebeurtenissen.** Een netwerklocatie die is ingesteld om te waarschuwen wanneer ze ongezond is, opent een waarschuwing zodra haar overzicht niet meer operationeel is, en je detectieregels voor beveiligingsgebeurtenissen openen ook waarschuwingen. Zie [Netwerklocaties (gezondheidsoverzicht en uptime)](/docs/monitor/network-sites) en [Beveiligingsgebeurtenissen (SIEM)](/docs/telemetry/security-events).
- **Een oproep.** `/oneuptime page` in Slack of Microsoft Teams, overal behalve in het eigen kanaal van een incident of een waarschuwing, opent een waarschuwing met je bericht als titel en roept de mensen op die je noemt. De oproepblokken van een workflow doen hetzelfde met de titel en het bericht die je ze meegeeft. Zie [Iemand oproepen vanuit Slack](/docs/workspace-connections/slack#iemand-oproepen-vanuit-slack) en [Paging](/docs/workflows/components#paging).
- **De API, Terraform en workflows.** Waarschuwingen zijn een gewone resource: `/api/alert`, de Terraform-resource `oneuptime_alert` en de stap **Waarschuwing aanmaken (één record)** van een workflow.

## Waar waarschuwingen in het dashboard staan

Open **Waarschuwingen** via het menu **Producten** in de bovenste balk. De lijst met waarschuwingen staat op `/dashboard/{projectId}/alerts`, en het zijmenu bevat alles rond waarschuwingen:

| Sectie            | Wat je daar doet                                                                                                          |
| ----------------- | ------------------------------------------------------------------------------------------------------------------------- |
| **Waarschuwingen** | **Alle waarschuwingen** en **Actieve waarschuwingen**, waarvan de rode badge de waarschuwingen telt die nog niet zijn opgelost. |
| **Episoden** | **Alle episodes** en **Actieve episodes**: gerelateerde waarschuwingen, gebundeld tot één probleem om aan te werken. |
| **AI**            | **Inzichten**, **Activiteit** en **Instellingen**: wat OneUptime AI van je waarschuwingen heeft geleerd, alles wat het heeft gedaan en wat het mag doen. |
| **Werkruimte**    | **Slack**, **Microsoft Teams**, **Mattermost** en **Matrix**, afhankelijk van wat het project heeft gekoppeld, of **Werkruimte koppelen** als het er geen heeft. |
| **Regels** | **Alle regels**, **Groeperingsregels**, **Bereikbaarheidsregels**, **Incidentregels**, **Eigenaarsregels**, **Runbook-regels**, **Privacyregels**, **Labelregels**, **Herinneringsregels**, **Auditlogboeken**. |
| **Instellingen** | **Statussen en ernst**, **Sjablonen en velden**, **Nummering**, **Gegevensbewaring**. |

**Waarschuwingen** en **Episoden** zijn open; **AI**, **Werkruimte**, **Regels**, **Instellingen** en **Ontwikkelaars** beginnen ingeklapt, en een sectie gaat vanzelf open wanneer je op een van haar pagina's bent. De configuratie van waarschuwingen staat hier, niet in **Projectinstellingen**.

De lijst toont **Waarschuwingsnummer**, **Titel**, **Status**, **Ernst**, **Bevestigd door** (wie dat deed, met het tijdstip onder de aanwijzer), **Getroffen resources** (gekoppelde infrastructuur of services, of de monitor van de waarschuwing als er niets is gekoppeld), **Aangemaakt**, **Opgelost** (het moment van oplossen; de kolom is verborgen tot u hem aanzet bij **Kolommen** in het menu **⋯** van de lijst), **Duur**, **Episode**, **Labels** en **Eigenaren**. Selecteer waarschuwingen om er meerdere tegelijk te bewerken: **Bevestigen**, **Oplossen**, **Status wijzigen**, **Ernst wijzigen**, **Aan mij toewijzen**, **Eigenaar toevoegen**, **Eigenaar verwijderen**, **Labels toevoegen**, **Labels verwijderen**, **Koppelen aan incident**, **Incident melden** of verwijderen.

Het menu **⋯** aan het eind van de rij van elke waarschuwing doet hetzelfde voor alleen die waarschuwing: **Bevestigen** en **Oplossen** zolang de waarschuwing die stap kan zetten, **Status wijzigen**, **Ernst wijzigen**, **Aan mij toewijzen** totdat je de eigenaar bent, en **Eigenaar toevoegen** om haar aan iemand anders over te dragen.

## Een waarschuwing met de hand aanmaken

:::steps
### Het formulier openen

Ga naar **Waarschuwingen → Alle waarschuwingen** en klik op **Waarschuwing maken**. Het formulier **Nieuwe waarschuwing aanmaken** opent op de eerste stap, **Waarschuwingsdetails**.

### De waarschuwing beschrijven

Vul de **Titel** in en kies een **Ernst van waarschuwing**; beide zijn verplicht. Voeg een **Beschrijving** toe als dat helpt. Onder **Meer velden**, ingeklapt, kun je een **Initiële status** kiezen, **Labels** toevoegen of **Privéwaarschuwing** aanzetten. Daar wacht ook **Eigenaren**: je wordt hoe dan ook eigenaar van de waarschuwing die je maakt, en elk team waarvan je lid bent, is onder de kiezer één klik verwijderd. Een master-admin, die de hele installatie beheert, is de enige uitzondering: die wordt geen eigenaar van wat hij of zij maakt.

### Kiezen wat ze treft en wie wordt opgeroepen

Klik op **Volgende** om naar **Middelen en bereikbaarheid** te gaan. Kies de **Monitor** waar het om gaat en alle **Andere getroffen resources**, zoals hosts, netwerkapparaten, Kubernetes-clusters of services. Kies bij **Bereikbaarheidsbeleid** het beleid dat moet draaien wanneer de waarschuwing wordt aangemaakt.

### Haar aanmaken

Klik op **Volgende** om de samenvatting te controleren en daarna op **Waarschuwing maken**. De eigen pagina van de waarschuwing opent, en de regels beginnen te draaien. In de samenvatting noemt de rij **Eigenaren** elke eigenaarsregel die iemand zal toevoegen, en wie: zie [Wie de eigenaar wordt](/docs/incidents/declaring-incidents#wie-de-eigenaar-wordt).
:::

Laat je **Initiële status** leeg, dan begint de waarschuwing waar elke nieuwe waarschuwing begint: in je aanmaakstatus, **Geïdentificeerd** in een nieuw project. Kies je een latere status, dan leg je een waarschuwing vast die al wordt afgehandeld, of die al voorbij is; zie [Al bevestigd of opgelost aangemaakt](#al-bevestigd-of-opgelost-aangemaakt).

## Wat er gebeurt wanneer een waarschuwing wordt aangemaakt

Zodra een waarschuwing wordt aangemaakt, doorloopt OneUptime deze stappen, in deze volgorde:

1. **Ze krijgt een nummer en een status.** Het waarschuwingsnummer komt van een teller per project en wordt met je voorvoegsel getoond (`ALT-42`). De waarschuwing begint in je aanmaakstatus, tenzij het formulier, de API, een workflow of AI vragen een andere koos.
2. **Privacyregels draaien eerst**, zodat alles daarna weet of de waarschuwing privé is.
3. **Eigenaren en labels worden toegevoegd**: die welke de criteria van de monitor of het verzoek noemen, daarna die van overeenkomende eigenaars- en labelregels.
4. **Bereikbaarheidsregels voegen hun beleid toe**, daarna starten runbook-regels de runbooks die overeenkomen.
5. **Groeperingsregels plaatsen haar in een episode**, wanneer er een overeenkomt. Zie [Waarschuwingsepisoden en groeperingsregels](/docs/alerts/episodes).
6. **Bereikbaarheidsbeleid draait.** Elk beleid op de waarschuwing roept zijn mensen tegelijk op; als er één faalt, stopt dat de andere niet. Daarna meldt de eerste passende incidentregel een incident uit de waarschuwing, meteen of zodra de wachttijd om is.
7. **De feed en je chattools horen ervan.** Een vermelding **Waarschuwing aangemaakt** wordt als eerste vermelding in **Waarschuwingsfeed** geschreven, en de kanalen die je Slack- en Microsoft Teams-regels noemen, worden ingelicht; een regel kan een kanaal voor de waarschuwing aanmaken. De regels zien de eigenaren en labels waarmee de waarschuwing is aangemaakt, dus een regel die vraagt wie eigenaar is van een waarschuwing, of welke labels ze heeft, plaatst haar ook. Wat er intussen over de waarschuwing is gezegd, zoals de zojuist toegevoegde eigenaren en wie er is opgeroepen, volgt in die kanalen op **Waarschuwing aangemaakt**. Het oproepen wacht nooit op Slack of Microsoft Teams: als die traag zijn, komen alleen deze berichten later, en een kanaal dat voor de waarschuwing is aangemaakt, voegt de al opgeroepen mensen toe wanneer zijn regel de mensen met bereikbaarheidsdienst toevoegt.
8. **Herinneringen worden ingepland**, wanneer een herinneringsregel overeenkomt, en **OneUptime AI** onderzoekt de waarschuwing wanneer **Nieuwe waarschuwingen onderzoeken** aan staat onder **Waarschuwingen → AI → Instellingen**, en herstelt haar wanneer **Nieuwe waarschuwingen automatisch herstellen** aan staat. Zie [AI SRE](/docs/ai/ai-sre).

Een achtergrondtaak licht de eigenaren van de waarschuwing ongeveer een minuut na het aanmaken in, iedere eigenaar die ze dan heeft, en de workflowtrigger **Bij aanmaken: Waarschuwing** start elke workflow die erop is gebouwd.

De stappen 1 tot en met 6 worden meteen uitgevoerd, op de server die het aanmaken ontving. De stappen 7 en 8 worden uitgevoerd in een achtergrondtaak, en elke worker voert een vast aantal van deze taken tegelijk uit (`RECORD_CREATED_FOLLOW_UP_CONCURRENCY`, standaard 20). In een storm van waarschuwingen wachten ze op hun beurt in de wachtrij, en een project met minder nieuwe waarschuwingen gaat eerst. Een waarschuwing die is opgelost voordat haar taak wordt uitgevoerd, krijgt geen eigen kanaal; haar bericht **Waarschuwing aangemaakt** gaat nog steeds naar de kanalen die je regels noemen. Stopt die server voordat de oproepen klaar zijn, dan neemt de taak het ongeveer een minuut later over. Die voert elke stap uit die niet af was, en niets wordt twee keer uitgevoerd: een beleid dat al heeft opgeroepen, roept niet opnieuw op.

Om personen en teams al bij het aanmaken eigenaar van de waarschuwing te maken, zodat deze melding hen bereikt en niet de Projecteigenaren, geef je ze mee met het aanmaken: via de API stuur je hun id's in `miscDataProps`, als `{ "ownerUsers": ["<user id>"], "ownerTeams": ["<team id>"] }`, met `POST /api/alert`; in een workflow kies je ze onder **Eigenaarsgebruikers** en **Eigenaarsteams** van **Waarschuwing aanmaken (één record)**; via MCP geef je `ownerUsers` en `ownerTeams` door aan `create_alert`. Een verzoek waarvan de afzender die eigenaren niet mag toevoegen, wordt geweigerd voordat er iets wordt opgeslagen. Eigenaren die een apart verzoek na het aanmaken toevoegt, horen er alleen van als ze binnen die minuut zijn toegevoegd.

### Al bevestigd of opgelost aangemaakt

Een waarschuwing die in een latere status begint, legt een probleem vast dat al wordt afgehandeld, dus wordt ze niet als nieuwe noodsituatie behandeld:

- **In of na je bevestigde status** draait geen bereikbaarheidsbeleid. De waarschuwing houdt haar beleid, en haar feed zegt in één regel waarom niemand is opgeroepen. Ze kan zich bij een open episode voegen, maar opent er nooit een, want dat zou via het beleid van de episode oproepen.
- **In of na je opgeloste status** is de waarschuwing voorbij: ze wordt in geen episode gegroepeerd, geen runbook, automatisch herstel of incidentregel werkt erop, OneUptime AI onderzoekt haar niet, en er wordt geen Slack- of Microsoft Teams-kanaal voor haar aangemaakt.

Haar regels, haar eigenaren, haar feed en haar eerste status gebeuren in beide gevallen toch. Incidenten volgen dezelfde regel: zie [Al bevestigd of opgelost gemeld](/docs/incidents/declaring-incidents#al-bevestigd-of-opgelost-gemeld).

## Op een waarschuwing reageren

Open de waarschuwing. De kop toont haar status, haar ernst, hoe lang ze al duurt, haar eigenaren en de monitor en episode waartoe ze behoort, met de knoppen die je volgende stap nodig heeft:

- **Bevestigen** zegt dat iemand ermee bezig is. Het voorkomt dat het bereikbaarheidsbeleid van de waarschuwing het volgende niveau oproept.
- **Oplossen** sluit haar. De waarschuwing verlaat **Actieve waarschuwingen**, en haar herinneringen stoppen.
- **Markeren als {{state}}** zet haar in een eigen status, zoals "In onderzoek". Het is de hoofdknop als die status de volgende in je volgorde is; de pijl op de hoofdknop toont de andere statussen.
- **Incident melden** opent een nieuw incident, vooraf ingevuld vanuit de waarschuwing, wanneer blijkt dat het probleem gebruikers treft. Zie [Gekoppelde waarschuwingen](/docs/incidents/linked-alerts).

Een overgang naar een andere status vraagt om bevestiging, met een optionele privénotitie ingeklapt onder **Privénotitie toevoegen**. Oplossen vanuit de kop klapt ook **Hoofdoorzaak toevoegen** in: waarom het gebeurde, wat de hoofdoorzaak van de waarschuwing wordt en waaraan het onderzoek van OneUptime AI wordt getoetst. Wat elke status doet, staat op [Waarschuwingsstatussen en ernstniveaus](/docs/alerts/states-and-severities).

Terwijl je eraan werkt, leg je wat je leert vast als **Privénotities**, vul je de pagina's **Hoofdoorzaak** en **Herstel** in en voeg je **Eigenaren** toe. Het menu **Acties** van **Waarschuwingsfeed** voert ook een runbook uit met **Runbook uitvoeren**, of roept meer mensen op met **Bereikbaarheidsdienstbeleid uitvoeren**.

## Wat elke pagina van een waarschuwing toont

| Sectie in het zijmenu | Pagina's                                                                                                   |
| --------------------- | ---------------------------------------------------------------------------------------------------------- |
| **Overzicht** | **Overzicht** en **Statustijdlijn** |
| **Onderzoek** | **Beschrijving**, **Hoofdoorzaak**, **Herstel**, **Runbooks**, **Gekoppelde incidenten**, **Privénotities** |
| **Team** | **Bereikbaarheidsuitvoeringen** en **Eigenaren**: wie er voor de waarschuwing werd opgeroepen, en wie haar eigenaar is |
| **Meldingen**         | **Meldingslogboeken** en **AI-activiteit**: elk bericht dat over de waarschuwing is verstuurd, en alles wat AI ervoor deed |
| **Ontwikkelaars**     | **Terraform**, **Crossplane**, **API**, **CLI** en **AI-assistenten**: de waarschuwing vanuit code beheerd                 |
| **Geavanceerd** | **Aangepaste velden**, **Instellingen**, **Auditlogboeken**, **Waarschuwing verwijderen** |

**Overzicht**, **Onderzoek** en **Team** zijn open; de andere secties blijven ingeklapt tot je erop klikt.

- **Overzicht** — de rij statussen in de kop laat zien hoe ver de waarschuwing is: onder elke status die ze heeft bereikt, wanneer dat was, wie of wat haar daarheen bracht en hoe lang na het aanmaken. Hoe lang ze duurt staat naast de ernst, en onder de statussen staan haar **Eigenaren**, teams eerst, en haar episode. De kaart **Wat er gebeurde** staat bovenaan de pagina — de beschrijving van de waarschuwing en haar **Hoofdoorzaak** — dan de kaart **OneUptime AI**, met **OneUptime AI vragen** onderaan, en **Waarschuwingsfeed** legt alles vast wat met de waarschuwing gebeurde. Heeft een monitor de waarschuwing aangemaakt, dan noemt **Evaluatiedetails** onder de hoofdoorzaak de filters die overeenkwamen en wat elk vond, en **Details tonen** voegt een fragment van het antwoord en de controle zelf toe. Zie [Wat een incident of waarschuwing van de controle bewaart](/docs/monitor/criteria-and-statuses#wat-een-incident-of-waarschuwing-van-de-controle-bewaart). Heeft een metriekmonitor de waarschuwing aangemaakt, dan toont de telemetriekaart de metrieken die de monitor bewaakte rond het begin van de waarschuwing, met de waarde waarmee de monitor ze vergeleek als lijn en de eigen momenten van de waarschuwing gemarkeerd: kies een ander tijdsbereik, sleep over een grafiek om in te zoomen, of wijzig en voeg metrieken toe op die plek, en de andere tabbladen volgen hetzelfde bereik. Heeft een logboek-, trace- of uitzonderingsmonitor haar aangemaakt, dan toont de kaart wat de query van de monitor vond in het venster dat hij evalueerde: kies een ander bereik rond de waarschuwing, of een eigen bereik, en elk tabblad volgt; sleep over de volumegrafiek om in te zoomen, en **Opnieuw instellen** gaat terug naar wat de monitor zag. Daarnaast staan de kaart **Getroffen resources**, met haar monitor als eerste, de kaart **Waarschuwingsdetails** en de metingen van de waarschuwing.
- **Statustijdlijn** — elke status waarin de waarschuwing heeft gestaan, wanneer en hoe lang. Zie [De statustijdlijn](/docs/alerts/states-and-severities#de-statustijdlijn).
- **Beschrijving**, **Hoofdoorzaak**, **Herstel** — drie Markdown-pagina's. De pagina Hoofdoorzaak toont ook de metrieken achter de waarschuwing, zoals de telemetriekaart van het overzicht doet, zodat je ze over elk bereik rond de waarschuwing kunt lezen terwijl je opschrijft waarom ze afging. Heeft de waarschuwing geen momentopname van een metriekcontrole bewaard (een waarschuwing die met de hand op een metriekmonitor is gemaakt, bijvoorbeeld), dan toont de pagina de metrieken van die monitor zoals de monitor ze nu leest, en zegt dat.
- **Gekoppelde incidenten** — de incidenten waar deze waarschuwing deel van uitmaakt, met **Incident koppelen** en **Incident melden**.
- **Instellingen** — **Wie deze waarschuwing kan zien**, met de schakelaar **Privéwaarschuwing**, en **Herinneringen**, met **Herinneringen sturen**. Elke schakelaar slaat op zodra je hem omzet.

## Privéwaarschuwingen

Een privéwaarschuwing is alleen zichtbaar voor haar eigenaren, de eigenaar-gebruikers en de leden van haar eigenaar-teams, en voor de Projectbeheerders en Projecteigenaren. Niemand anders in het project kan haar openen.

Maak een waarschuwing privé met **Privéwaarschuwing** onder **Meer velden** in het aanmaakformulier of in de criteria van een monitor, met **Waarschuwingen → Regels → Privacyregels**, of later op haar pagina **Instellingen**, die **Deze waarschuwing privé maken?** vraagt voordat de waarschuwing wordt verborgen. Hoor je bij geen van deze mensen, dan verlies je zelf ook de toegang.

Een episode die door een privéwaarschuwing wordt geopend, is niet privé en toont dus nooit de titel of beschrijving van de waarschuwing: waar haar titel of beschrijving die zou bevatten, staat "Private alert".

## Wie van een waarschuwing hoort

- **Wie dienst heeft.** Het bereikbaarheidsbeleid van de waarschuwing roept zijn mensen op, elk zoals die het heeft ingesteld onder **Gebruikersinstellingen → Hoe ik bereikbaar ben**, op het tabblad **Waarschuwingen**. Wie de oproep beantwoordt, bevestigt de waarschuwing, en het oproepen stopt.
- **Haar eigenaren.** Per e-mail, tenzij ze andere kanalen kozen onder **Gebruikersinstellingen → Meldingsinstellingen**, op het tabblad **Waarschuwingen**: **Waarschuwing aangemaakt**, **Status van waarschuwing gewijzigd** en **Waarschuwingsherinnering** staan standaard aan, en **Notitie bij waarschuwing geplaatst** en **Toegevoegd als eigenaar van waarschuwing** staan uit tot iemand ze aanzet. Een waarschuwing zonder eigenaren licht in plaats daarvan de Projecteigenaren in. Wie al door de dienstoproep van de waarschuwing is bereikt, krijgt geen tweede melding dat ze is aangemaakt. Stopt OneUptime terwijl het een melding verstuurt, dan krijgen de mensen bij wie het nog niet was aangekomen die zodra OneUptime terug is, een paar minuten later, en niemand krijgt hem twee keer.
- **Je chattools.** **Waarschuwingen → Werkruimte** bevat de Slack- en Microsoft Teams-regels die waarschuwingen en episodes in kanalen plaatsen. Zie [Slack](/docs/workspace-connections/slack) en [Microsoft Teams](/docs/workspace-connections/microsoft-teams).
- **Wie bericht kreeg.** Het **Overzicht** van een waarschuwing heeft een kaart **Wie bericht kreeg**: wie OneUptime over de waarschuwing bericht heeft gestuurd, waarmee en wat mislukte, zoals het gebeurde, één regel per persoon en kanaal, met elke oproep en melding onder **Details tonen**. Ze leest zich opnieuw in zolang de waarschuwing open is en toont alleen wat u al kunt lezen: meldingen die u niet kunt openen, worden geteld, nooit genoemd.

## Probleemoplossing

:::details Niemand werd opgeroepen voor een nieuwe waarschuwing
Open de pagina **Bereikbaarheidsuitvoeringen** van de waarschuwing. Is die leeg, dan had de waarschuwing geen bereikbaarheidsbeleid: er werd er geen gekozen in het formulier of in de criteria van de monitor, en geen bereikbaarheidsregel kwam overeen. Is de waarschuwing al bevestigd of opgelost aangemaakt, dan zegt haar feed dat niemand werd opgeroepen, en waarom.
:::

:::details De monitor blijft falen, maar er verschijnt geen nieuwe waarschuwing
Een criterium houdt één open waarschuwing tegelijk aan. Tot die waarschuwing is opgelost, voegt de monitor niets nieuws toe voor hetzelfde criterium. Los haar op, of zet **Waarschuwing automatisch oplossen** aan zodat de monitor haar oplost wanneer het criterium niet meer overeenkomt.
:::

:::details Een collega kan een waarschuwing openen die ik niet kan vinden
De waarschuwing is waarschijnlijk privé. Vraag een Projectbeheerder om je als eigenaar toe te voegen, of om **Privéwaarschuwing** uit te zetten op de pagina **Instellingen** van de waarschuwing.
:::

## Volgende stappen

:::cards
- [Waarschuwingsstatussen en ernstniveaus](/docs/alerts/states-and-severities): Wat bevestigen en oplossen doen, en hoe je eigen statussen toevoegt.
- [Waarschuwingsepisoden en groeperingsregels](/docs/alerts/episodes): Maak van een stroom waarschuwingen één ding om af te handelen.
- [Waarschuwingsregels en instellingen](/docs/alerts/settings): Automatisch oproepen, eigenaren toewijzen, labelen en herinneren.
- [Gekoppelde waarschuwingen](/docs/incidents/linked-alerts): Koppel waarschuwingen aan het incident dat ze verklaart.
:::
