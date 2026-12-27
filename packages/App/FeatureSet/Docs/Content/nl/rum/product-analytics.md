# Productanalyse

Productanalyse telt de mensen die een RUM-applicatie gebruiken, hoe hun sessies verlopen en wat ze doen: actieve, nieuwe, terugkerende, aangemelde en inactieve gebruikers, sessies per apparaat, browser, land en pagina, en de gebeurtenissen die je app verzendt, als trends, trechters en retentie. Ze telt de sessies die [Sessieherhaling](/docs/telemetry/session-replay) opneemt en de gebeurtenissen die de recorder daarvan verzendt, heeft dus geen eigen snippet nodig, en bewaart haar cijfers 13 maanden, lang nadat de opnamen zijn verlopen.

:::cards
- [Gebruikers](#gebruikers): Actieve, nieuwe, terugkerende, aangemelde, alle en inactieve gebruikers.
- [Sessies](#sessies): Hoeveel, hoe lang, en per apparaat, browser, land en pagina.
- [Gebeurtenissen en metrieken verzenden](#gebeurtenissen-en-metrieken-verzenden): Wat mensen doen, en de getallen die je pagina meet.
- [Gebeurtenissen](#gebeurtenissen): Hoe vaak iets gebeurde, wie het deed en waar.
- [Trechters](#trechters): Wie doorging, stap voor stap, en hoe lang dat duurde.
- [Gebruikersretentie](#gebruikersretentie): Wie terugkwam, cohort na cohort.
:::

## Voordat je begint

- Een RUM-applicatie met [Sessieherhaling](/docs/telemetry/session-replay): de recorder daarvan neemt de sessies op die deze pagina's tellen, en verzendt de gebeurtenissen.
- **Het Growth-abonnement, op OneUptime Cloud.** Met een lager abonnement gaan deze pagina's niet open en wordt er geen sessie opgenomen. De gebeurtenissen die je app verzendt, worden nog steeds aangenomen en staan hier zodra het project dat abonnement heeft. Een zelfgehoste server heeft geen abonnement nodig.

## Hoe mensen worden geteld

Het zijmenu van een applicatie heeft een sectie **Productanalyse**: **Gebruikers**, **Sessies**, **Gebeurtenissen**, **Trechters**, **Gebruikersretentie**, **Gebruikersstromen** en **Analyse-instellingen**. **Gebruikers** en **Sessies** tellen de sessies die Sessieherhaling opneemt: ze beginnen dus wanneer de recorder van de applicatie begint, en een sessie die het herhalingsbeleid niet opneemt, wordt niet geteld. Op een installatie die is bijgewerkt vanaf een versie zonder Productanalyse, kopieert de upgrade de sessies die Sessieherhaling nog bewaarde, zodat ze beginnen bij de oudste opname die nog wordt bewaard. Elke sessie telt voor één persoon, of voor niemand:

```mermaid title="Voor wie een sessie telt"
flowchart TB
    session["Een opgenomen sessie"] --> named{"Noemde identify()<br/>een gebruiker?"}
    named -->|"ja"| user["Die aangemelde<br/>gebruiker"]
    named -->|"nee"| visitor{"Draagt ze een<br/>bezoekers-ID?"}
    visitor -->|"ja"| browser["De anonieme bezoeker<br/>van die browser"]
    visitor -->|"nee"| nobody["Een sessie,<br/>maar niemand"]
```

- **Een aangemelde gebruiker telt één keer**, op elke browser en elk apparaat dat hij gebruikt: hij wordt herkend aan de eenrichtingshash van de referentie die je pagina aan `identify()` gaf (zie [Je gebruikers identificeren](/docs/telemetry/session-replay#je-gebruikers-identificeren)).
- **Een anonieme browser telt één keer**, via zijn [anonieme bezoekers-ID](/docs/telemetry/session-replay#anonieme-bezoekers). Twee browsers zijn twee bezoekers, en de sessies die een browser had voordat iemand zich erop aanmeldde, blijven van zijn bezoeker.
- **Een sessie van een oudere recorder**, die geen bezoekers-ID stuurde, telt als sessie maar niet als persoon.

**Gebeurtenissen**, **Trechters** en **Gebruikersretentie** tellen mensen op dezelfde manier, uit de gebeurtenissen die de recorder vanuit elke sessie verzendt, opgenomen of niet (zie [Gebeurtenissen en metrieken verzenden](#gebeurtenissen-en-metrieken-verzenden)).

Dagen worden geteld in je eigen tijdzone.

## Gebruikers

**Gebruikers** telt de mensen van de periode die je kiest:

| Tegel | Wat ze telt |
| --- | --- |
| **Actieve gebruikers** | Iedereen die in de periode kwam: elke aangemelde gebruiker één keer en elke anonieme browser één keer. |
| **Nieuwe gebruikers** | Actieve gebruikers van wie het eerste bezoek in de periode viel. |
| **Terugkerende gebruikers** | Actieve gebruikers die al vóór het begin van de periode waren gekomen. |
| **Aangemelde gebruikers** | Actieve gebruikers die je app met `identify()` aanmeldde, en hun aandeel in alle actieve gebruikers. |
| **Totaal aantal gebruikers** | Iedereen die de applicatie heeft gezien in de maanden dat haar cijfers worden bewaard (standaard 13). |
| **Inactieve gebruikers** | Mensen die eerder kwamen maar niet in de laatste 30 dagen, of in de 7, 14, 60 of 90 dagen die je kiest. |

De eerste drie zeggen ook hoe ze veranderden ten opzichte van de periode ervoor. Onder de tegels tekent **Actieve gebruikers** voor elke dag de mensen die die dag kwamen, die in de 7 dagen tot die dag en die in de 30 dagen tot die dag, en **Nieuwe en terugkerende gebruikers** splitst de mensen van elke dag in tweeën.

**Personen** toont iedereen die de tegels tellen, één rij per persoon, de laatst geziene eerst, en het filter toont de mensen van één tegel, de anonieme bezoekers of iedereen. Open een persoon voor het eerste en laatste bezoek en elke sessie van die persoon uit de maanden dat de cijfers worden bewaard, met **Bekijken** bij elke sessie waarvan de opname nog wordt bewaard.

## Sessies

**Sessies** telt de sessies die in de periode begonnen: **Sessies**, **Aangemelde sessies**, **Mediane sessieduur**, **Pagina's per sessie**, **Sessies met fouten** en **Gefrustreerde sessies**. Onder de tegels:

- **Sessies per apparaat** tekent de sessies van elke dag vanaf desktops, telefoons en tablets. De sessie van een mobiele app op een scherm waarvan de korte zijde 600 punten of meer is, telt als die van een tablet.
- **Sessieduur** deelt de afgeronde sessies in naar hoe lang ze duurden, van minder dan 10 seconden tot meer dan 30 minuten. Een sessie die nog wordt opgenomen, heeft nog geen duur.
- **Uitsplitsing** rangschikt gebruikers en sessies op apparaattype, browser, besturingssysteem, land, appversie, startpagina of pagina, die met de meeste gebruikers eerst. De versie van een web-app is de versie die haar pagina aan de optie `appVersion` van de recorder geeft; een mobiele app meldt zijn eigen versie.

## Gebeurtenissen en metrieken verzenden

Gebeurtenissen worden verzonden zolang **Productanalysegebeurtenissen verzenden** aan staat, op de pagina **Analyse-instellingen** van de applicatie. Het staat aan voor een nieuwe applicatie, en uit voor een applicatie die is gemaakt voordat het bestond, dus zet het daar aan. Sessieherhaling moet ook aan staan voor de applicatie, want de recorder daarvan verzendt de gebeurtenissen, vanuit een webpagina en vanuit een React Native-app.

Elke sessie waarin de browserrecorder draait, verzendt zelf haar begin en elke pagina die ze bekijkt, de routewijzigingen van een single-page-app inbegrepen, of de steekproef en het beleid van de herhaling die sessie nu opnemen of niet. Een React Native-app verzendt het begin van haar sessie en elk scherm dat ze aan `setRoute()` doorgeeft als paginaweergave. Je eigen gebeurtenissen en getallen komen uit de code van je pagina of app:

```js
OneUptimeReplay.track("Signed up", { plan: "pro" });
OneUptimeReplay.metric("cart.value", 42.5, { currency: "EUR" });
```

| Aanroep | Wat die verzendt |
| --- | --- |
| `track(name, properties?)` | Een gebeurtenis die **Gebeurtenissen**, **Trechters** en **Gebruikersretentie** tellen, en een markering op de tijdlijn van de herhaling als de sessie wordt opgenomen. `name` ≤ 64 tekens; ≤ 20 eigenschappen met tekenreeks-, getal- of booleaanse waarden, sleutel ≤ 40 tekens, waarde ≤ 200 tekens. |
| `metric(name, value, attributes?)` | Een getal dat je pagina heeft gemeten, als punt van een metriek van de applicatie (zie [Dashboards en waarschuwingen](#dashboards-en-waarschuwingen)). `name` ≤ 100 tekens uit letters, cijfers, `_`, `.`, `-` en `/`, beginnend met een letter en niet met `oneuptime.`; `value` een eindig getal; `attributes` zoals de eigenschappen van `track()`. |

Voordat de recorder is geladen, zet je dezelfde aanroepen in `window.OneUptimeReplayQueue` als `["track", name, properties]` en `["metric", name, value, attributes]` (zie [JavaScript-API](/docs/telemetry/session-replay#javascript-api)).

- **Elke sessie, opgenomen of niet.** De steekproef en het uploadbeleid van de herhaling bepalen welke sessies worden opgenomen, niet welke worden geteld. Onder Do Not Track of Global Privacy Control wordt niets verzonden, en van een origin die de applicatie niet toestaat, wordt niets bewaard. Als het beleid toestemming vereist, wachten de gebeurtenissen op `grantConsent()`, hooguit 500, en `revokeConsent()` gooit ze weg.
- **Gemaskeerd zoals de opname.** Onder _Mask all text_ worden de waarden van eigenschappen en attributen gemaskeerd voordat ze de pagina verlaten, dus een uitsplitsing op een ervan toont plaatsaanduidingen in plaats van je waarden; namen van gebeurtenissen, sleutels van eigenschappen en waarden van metrieken worden verzonden zoals ze zijn geschreven. Een waarde die je in die modus moet kunnen lezen, hoort in een sessietag (`setTags()`), die nooit wordt gemaskeerd, dus houd persoonsgegevens erbuiten. Tags staan bij de sessie en in een zoekopdracht `tag:key=value` in de sessielijst, niet in de uitsplitsingen van deze pagina's. Om een eigenschap of attribuut onder die modus in de uitsplitsingen van deze pagina's te lezen, zet je de sleutel ervan onder **Leesbare gebeurteniseigenschappen** op de pagina **Herhalingsbeleid** van de applicatie: een waarde eronder die een korte code is, hoogstens 32 tekens uit `A-Z a-z 0-9 _ . : / -`, wordt verzonden zoals ze geschreven is, en elke andere waarde blijft gemaskeerd. De waarden van een React Native-app worden op dezelfde manier gemaskeerd, omdat de SDK ervan alle tekst maskeert: alleen een korte code onder een van die sleutels wordt verzonden zoals ze geschreven is. Een pagina wordt verzonden als haar pad, zonder query of fragment (een hashroute, `#/orders`, hoort bij het pad), en elk segment dat op een identifier lijkt (UUID's, e-mailadressen, lange reeksen cijfers, lange ondoorzichtige tokens) wordt vervangen door `[redacted]`, zoals in elk adres dat Session Replay bewaart; een eigenschap, attribuut of gebruikerseigenschap waarvan de waarde een adres is, wordt op dezelfde manier opgeschoond. OneUptime schoont ze opnieuw op wanneer de gebeurtenissen binnenkomen, dus voor de gebeurtenissen die je eigen code met de ingestiesleutel verzendt, geldt dezelfde regel.
- **In kleine batches**, elke 5 seconden en wanneer het tabblad wordt verborgen of de app naar de achtergrond gaat. Een gebeurtenis die OneUptime meer dan 3 dagen nadat ze plaatsvond bereikt, wordt weggegooid, en een project mag 60.000 gebeurtenissen en metriekpunten per minuut verzenden, al zijn applicaties samen; daarboven wacht de recorder en verzendt ze opnieuw. Een React Native-app bewaart ook wat hij nog niet heeft verzonden op het apparaat, tot 500 gebeurtenissen en 500 metriekpunten, en verzendt het na zijn volgende `start()`, zodat een sessie die offline werd gebruikt en daarna gesloten toch wordt geteld; `revokeConsent()` wist het.

`metric()` verzendt niets zolang de gebeurtenissen uit staan, en `getDiagnostics().productAnalytics` zegt of ze aan staan (zie [`getDiagnostics()`](/docs/telemetry/session-replay#getdiagnostics)).

### Gebruikerseigenschappen

Om gebeurtenissen uit te splitsen en te segmenteren naar wie ze deed, zet je kenmerksleutels van `identify()` onder **Gebruikerseigenschappen voor analyse** op **Analyse-instellingen**, zoals `["plan", "role"]`, hooguit 20, vergeleken zoals ze geschreven zijn. Elke gebeurtenis draagt dan die kenmerken van de aangemelde gebruiker, zoals je pagina ze aan `identify()` gaf. De andere kenmerken verlaten de pagina nooit, en geen enkel kenmerk doet dat zolang **Identiteit van eindgebruiker vastleggen** uit staat. Zet geen kenmerken in de lijst die persoonsgegevens bevatten, zoals een e-mailadres.

## Gebeurtenissen

**Gebeurtenissen** toont één gebeurtenis tegelijk: de vaakst voorkomende gebeurtenis van je app tot je een andere kiest, of de meest bekeken pagina zolang die er geen verzendt. De kiezer toont ook **Sessie gestart** en elke bekeken pagina, en **Alle gebeurtenissen**, eronder, toont elke gebeurtenis van de periode met hoe vaak ze plaatsvond en hoeveel mensen ze deden; kies er een om haar erboven te zien.

- De tegels tellen de **Gebeurtenissen** van de gebeurtenis, met hoeveel elke persoon er gemiddeld deed, haar **Gebruikers** en haar **Sessies**.
- **Gebeurtenissen en gebruikers** tekent voor elke dag hoe vaak de gebeurtenis plaatsvond, en hoeveel mensen ze die dag deden.
- **Uitsplitsing** rangschikt de gebeurtenis op apparaattype, browser, besturingssysteem, land, appversie, pagina, gebeurteniseigenschap of gebruikerseigenschap, met de gebeurtenissen, gebruikers en het aandeel van elke waarde. Kies een waarde om alleen die te tonen.

**Segment** beperkt de pagina tot de gebeurtenissen waarvan de velden de waarden hebben die je kiest: **Filter toevoegen**, dan een veld en een waarde, exact vergeleken. Een segment bevat hooguit 5 filters, en een gebeurtenis moet aan alle voldoen. Het adres van de pagina bewaart de gebeurtenis, de periode, het segment en de uitsplitsing, zodat een link dezelfde weergave opent.

## Trechters

**Trechters** volgt mensen door 2 tot 6 stappen in volgorde, elk een gebeurtenis zoals **Gebeurtenissen** ze toont. Van de mensen die de eerste stap in de periode deden, telt het hoeveel daarna de tweede deden, dan de derde, allemaal binnen de tijd die je kiest vanaf hun eerste stap: **Binnen 1 uur**, **Binnen 1 dag**, **Binnen 7 dagen**, **Binnen 14 dagen** of **Binnen 30 dagen**. **Stap toevoegen** voegt er een toe.

Onder **Conversie** staan het aandeel mensen dat elke stap deed en, voor elke stap, hoeveel mensen die bereikten, welk aandeel van de mensen van de eerste stap dat is, hoeveel er sinds de vorige stap afhaakten en de mediane tijd die ze er vanaf daar over deden. Wie het meer dan eens probeerde, telt één keer, met de poging die het verst kwam.

Het segment van een trechter, en dat van een retentietabel, neemt de velden die elke gebeurtenis draagt en gebruikerseigenschappen, niet de eigen eigenschappen van een gebeurtenis, omdat de stappen verschillende gebeurtenissen zijn.

## Gebruikersretentie

**Gebruikersretentie** groepeert mensen op de dag, week of maand van de periode waarin ze voor het eerst een gebeurtenis deden, de **Startgebeurtenis**, en toont welk aandeel van elke groep een andere deed, de **Terugkeergebeurtenis**, in dat tijdvak en in elk tijdvak erna. Beide zijn **Sessie gestart** tot je andere kiest.

**Cohorten** stelt het tijdvak in: **Per dag**, **Per week** of **Per maand**. Als de periode meer tijdvakken bevat dan één tabel toont, 32 dagen, 26 weken of 13 maanden, maakt de pagina de cohorten langer en zegt ze dat.

Elke rij is een cohort en hoeveel mensen het bevat, en elke cel het aandeel van hen dat in dat tijdvak terugkwam, donkerder naarmate het er meer waren. Een tijdvak dat nog niet is begonnen, blijft leeg.

**Alle cohorten**, erboven, telt de cohorten als één: in elk tijdvak de mensen die terugkwamen, gedeeld door de mensen van de cohorten die het hebben bereikt, zodat een cohort van 200 mensen vier keer zo zwaar weegt als een van 50. De rij verschijnt zodra twee cohorten iemand bevatten.

## Opgeslagen trechters en retentietabellen

**Opgeslagen trechters**, op de pagina **Trechters**, en **Opgeslagen retentietabellen**, op **Gebruikersretentie**, tonen wat je team voor de applicatie heeft opgeslagen, om het opnieuw te openen of op een dashboard te tonen. Een opgeslagen trechter bewaart zijn stappen, zijn tijd om ze af te ronden en zijn segment, en een opgeslagen retentietabel haar twee gebeurtenissen, haar tijdvak en haar segment. Geen van beide bewaart de periode: de pagina houdt haar eigen periode, en een dashboard leest zijn eigen.

- **+ Trechter opslaan** of **+ Retentietabel opslaan** slaat op wat de pagina toont, onder een naam. Een applicatie bewaart er hoogstens 100 van elk.
- Kies er een om hem te openen. Het adres van de pagina noemt hem, zodat een link hem opent voor iedereen die hem mag zien. Zodra je verandert wat hij toont, zegt zijn naam dat, en **Bijwerken** slaat de wijziging op.
- **Bewerken** geeft er een een andere naam, en **Verwijderen** verwijdert hem voor iedereen. **Weergave wissen** sluit de geopende en houdt wat de pagina toont.
- Een link naar een die is verwijderd, of die je niet mag zien, zegt dat, en de pagina opent zonder hem.

## Dashboards en waarschuwingen

Elke gebeurtenis wordt ook, minuut voor minuut, geteld als een metriek van de applicatie, en elke aanroep van `metric()` is een punt van een eigen metriek, onder de naam die hij opgeeft. Teken ze op de pagina **Metrieken** van de applicatie, voeg ze toe aan een dashboard, of laat een Metrics-monitor erop waarschuwen; **Metrieken openen**, onder **Alle gebeurtenissen**, opent de pagina.

| Metriek | Wat die telt | Per |
| --- | --- | --- |
| `oneuptime.rum.product.events` | Je `track()`-gebeurtenissen, per minuut | `event.name` |
| `oneuptime.rum.product.sessions` | Gestarte sessies, per minuut | `device.type` |
| `oneuptime.rum.product.page.views` | Bekeken pagina's, per minuut | `device.type` |

Deze drie worden niet gefactureerd, en `metric()` weigert een naam die met `oneuptime.` begint, zodat niets wat je pagina verzendt voor een van hen doorgaat. Je `metric()`-punten worden bewaard en gefactureerd zoals de andere metrieken van de applicatie.

Een opgeslagen trechter of retentietabel kan ook op een dashboard: de widgets **Trechter** en **Gebruikersretentie**, in de groep **Productanalyse** van de widgetcatalogus, tonen er een in het tijdsbereik van het dashboard, en **Openen in Trechters** of **Openen in Gebruikersretentie** opent hem op zijn pagina (zie [Dashboard-widgets](/docs/dashboards/widgets#productanalyse)). Een openbaar dashboard toont alleen hun titels, nooit hun cijfers: die tellen de eindgebruikers van je applicatie.

## Privacy en bewaring

- **13 maanden.** De cijfers van een maand worden verwijderd op de eerste dag van de 13e maand erna, zodat de laatste 12 volle maanden er altijd zijn, wat de eigen bewaartermijn van de opnamen ook is (standaard 7 dagen). Gebeurtenissen worden op dezelfde manier bewaard. 13 maanden is de standaard: een applicatie kan in plaats daarvan 3, 6 of 25 bewaren, gekozen in **Bewaartermijn productanalyse** onder **Meer instellingen** op haar pagina **Analyse-instellingen**, en een kortere keuze verwijdert de oudere maanden binnen een dag.
- **Geen namen opgeslagen.** De cijfers bewaren de eenrichtingssleutel van een aangemelde gebruiker en de bezoekers-ID van een browser, nooit de referentie of een IP-adres, en van de kenmerken alleen de gebruikerseigenschappen die je opgeeft. Een rij noemt een aangemelde gebruiker alleen zolang een van diens opnamen nog wordt bewaard, en alleen voor een rol die identiteit mag lezen; anders staat er **Aangemelde gebruiker** of **Anonieme bezoeker** en het begin van de ID.
- **Op verzoek gewist.** Een wisverzoek verwijdert ook hier de bijbehorende cijfers en gebeurtenissen (zie [Sessies wissen](/docs/telemetry/session-replay#sessies-wissen)). Het aantal `productAnalyticsRowsDeleted` zegt hoeveel rijen het hier heeft verwijderd. Het verandert **Opgeslagen trechters** en **Opgeslagen retentietabellen** niet: hun namen en segmenten heeft je team zelf geschreven, zoals de titel van een dashboard, dus sla geen segment op dat een persoon noemt.

## Wie het kan zien

Deze pagina's lezen vraagt wat de sessielijst lezen vraagt: `ReadRumSessionReplay` (_List Session Replays_) of `ReadRumSessionReplayPayload` (_Watch Session Replays_), die Projecteigenaren en Projectbeheerders hebben. Zien wie een aangemelde gebruiker is, en mensen op naam zoeken, vraagt `ReadRumSessionReplayPayload` (_Watch Session Replays_), zoals [Wie een opname kan bekijken](/docs/telemetry/session-replay#wie-een-opname-kan-bekijken) beschrijft.

Opgeslagen trechters en retentietabellen opslaan, hernoemen en verwijderen vraagt dezelfde rechten als deze pagina's lezen, en een dashboardwidget toont er een alleen aan een lezer die ze heeft.

De gebeurtenissen aan- of uitzetten vraagt `EditRumApplication` (_Edit RUM Application_) of de rol Projecteigenaar, Projectbeheerder of Projectlid. Gebruikerseigenschappen opgeven vraagt `EditRumApplication` of de rol van eigenaar of beheerder, omdat het bepaalt wat er over aangemelde mensen wordt bewaard. Kiezen hoe lang de cijfers worden bewaard, vraagt hetzelfde als de gebeurtenissen aan- of uitzetten.

## Volgende stappen

:::cards
- [Sessieherhaling](/docs/telemetry/session-replay): Neem de sessies op die deze pagina's tellen, en bekijk ze.
- [Applicaties beheren](/docs/rum/applications): Namen, labels, eigenaren en bewaring.
- [RUM – Overzicht](/docs/rum/index): Wat een RUM-applicatie nog meer laat zien.
:::
