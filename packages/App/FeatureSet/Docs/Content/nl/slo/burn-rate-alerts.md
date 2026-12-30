# Waarschuwingen en incidenten voor verbruikssnelheid

Foutbudgetten vertellen u waar u staat; regels voor verbruikssnelheid vertellen u wanneer u uit bed moet. Als een SLO zijn foutbudget snel genoeg uitgeeft om ertoe te doen, geeft een regel voor verbruikssnelheid een waarschuwing, meldt hij een incident of allebei, met uw eigen titel en beschrijving, ernst, eigenaren, labels, escalatie naar de dienstdoende en meldingen in de werkruimte.

:::cards
- [Hoe een regel beslist](#hoe-een-regel-beslist-af-te-gaan): Twee vensters, allebei boven de drempel.
- [Standaardregels](#standaardregels): Fast burn, Slow burn en Slow leak, afgestemd op het venster van de SLO.
- [Een regel maken](#een-regel-maken-of-bewerken): Vijf stappen op de pagina Burn Rate Rules van de SLO.
- [Sjabloonvariabelen](#wat-elke-waarschuwing-en-elk-incident-zegt): Schrijf uw eigen titels en beschrijvingen.
:::

## Wat verbruikssnelheid betekent

De verbruikssnelheid is hoe snel u het foutbudget uitgeeft, vergeleken met een gelijkmatig tempo:

```text
burn rate = (share of time that was bad) ÷ (share of time the target allows to be bad)
```

Bij een verbruikssnelheid van 1 geeft u het budget precies over het venster uit en haalt u het doel zonder iets over te houden. Hogere getallen maken het eerder op. Voor een SLO van 99,9% over 30 dagen:

| Verbruikssnelheid, als die aanhoudt | Budget op na |
| --- | --- |
| 1 | 30 dagen |
| 2 | 15 dagen |
| 6 | 5 dagen |
| 14.4 | ongeveer 2 dagen (50 uur) |

De verbruikssnelheid hangt niet af van hoeveel budget er over is. Ze beantwoordt "hoe erg is het nu?", en dat is wat u moet weten om te beslissen of u iemand oproept.

Om in plaats daarvan te handelen naar hoeveel budget er over is, bijvoorbeeld alleen nog betrouwbaarheidswerk uitbrengen zodra er een kwart van over is, geeft u de SLO een [foutbudgetbeleid](/docs/slo/error-budget-policy).

## Hoe een regel beslist af te gaan

OneUptime controleert elke ingeschakelde regel voor verbruikssnelheid bij elke evaluatie van de SLO, elke 5 minuten. Elke regel meet de verbruikssnelheid over twee vensters en gaat alleen af als beide op of boven zijn drempel zitten:

- Het **lange venster** (bijvoorbeeld 1 uur) laat zien dat het verbruik aanhoudt en ertoe doet, en niet één mislukte controle is.
- Het **korte venster** (bijvoorbeeld 5 minuten) laat zien dat het nog steeds gebeurt. Zonder dat venster zou een piek van een uur geleden blijven waarschuwen, lang nadat alles hersteld is.

Dat is het patroon met meerdere vensters en meerdere verbruikssnelheden uit het Google SRE Workbook, en wat OneUptime voor u instelt.

```mermaid title="Wat een regel voor verbruikssnelheid bij elke evaluatie doet"
flowchart TB
    start["De SLO wordt geëvalueerd"] --> long(["Lang venster<br/>op of boven<br/>de drempel?"])
    long -->|"Nee"| recover["Open items oplossen,<br/>als automatisch<br/>oplossen aan staat"]
    long -->|"Ja"| short(["Kort venster<br/>op of boven<br/>de drempel?"])
    short -->|"Nee"| hold["Open laten wat<br/>open staat"]
    short -->|"Ja"| fire["Waarschuwing geven,<br/>incident melden<br/>of allebei"]
```

Een regel kan pas afgaan als de SLO een volledig lang venster aan bewakingsgeschiedenis heeft: anders zou de allereerste mislukte controle van een monitor, gedeeld door een paar minuten geschiedenis, een enorme verbruikssnelheid opleveren. Een nieuwe SLO kan zijn regel **Fast burn** dus niet in het eerste uur laten afgaan, zijn regel **Slow burn** niet in de eerste zes en zijn regel **Slow leak** niet in de eerste drie dagen. Heeft een SLO later niet meer zoveel geschiedenis, bijvoorbeeld nadat zijn monitoren zijn vervangen door nieuwe, dan lost de regel op wat hij had geopend in plaats van het te laten hangen. Een regel gaat ook niet af terwijl een van de monitoren van de SLO in gepland onderhoud is: zie [Gepland onderhoud](#gepland-onderhoud).

Bij een SLO met [servicetijden](/docs/slo/introduction#servicetijden) bevatten beide vensters alleen service-uren. Met tijden van 09:00 tot 17:00 reikt het venster van 6 uur om 10:00 op een dinsdag terug tot 12:00 op maandag. Buiten de servicetijden staan de vensters stil: een regel geeft niets nieuws af, en wat hij open heeft, blijft open tot de volgende servicetijden.

## Standaardregels

Elke nieuwe SLO krijgt drie regels voor verbruikssnelheid. Voor een venster van 30 dagen:

| Regel | Drempel | Lang venster | Kort venster | Gaat af als |
| --- | --- | --- | --- | --- |
| **Fast burn** | 14.4× | 1 uur | 5 minuten | Ongeveer 2% van het budget in een uur opgaat: het zou in ongeveer 2 dagen op zijn. |
| **Slow burn** | 6× | 6 uur | 30 minuten | Ongeveer 5% van het budget in zes uur opgaat: het zou in ongeveer 5 dagen op zijn. |
| **Slow leak** | 1× | 3 dagen | 6 uur | Ongeveer 10% van het budget in drie dagen opgaat: het zou tegen het einde van het venster op zijn. |

Fast burn en Slow burn zijn oproepen: ze geven een waarschuwing met de hoogste waarschuwingsernst van het project. Slow leak is een ticket: hij geeft zijn waarschuwing met de laagste waarschuwingsernst van het project. Hij vangt een gestaag verbruik op dat de andere twee nooit bereiken: bij 3× is een budget van 99,9% in 10 dagen op, en toch gaat alleen Slow leak af. Nadat zijn waarschuwing is opgelost, wacht hij 24 uur, niet zijn lange venster van 3 dagen, voordat hij een nieuwe geeft.

De drempels zijn berekend voor een budget van 30 dagen, dus OneUptime stemt ze af op het venster van uw SLO. Fast burn en Slow burn betekenen altijd "2% van het budget in 1 uur" en "5% van het budget in 6 uur":

| Venster van de SLO | Drempel Fast burn | Drempel Slow burn |
| --- | --- | --- |
| 7 dagen | 3.36× | 1.4× |
| 28 dagen | 13.44× | 5.6× |
| 30 dagen | 14.4× | 6× |
| 90 dagen | 43.2× | 18× |

Slow leak betekent altijd "10% van het budget in zijn lange venster". Bij een venster van 30 dagen of meer blijven zijn vensters 3 dagen en 6 uur en groeit zijn drempel mee met het venster. Bij een korter venster is zijn lange venster een tiende van het venster van de SLO en zijn korte venster een twaalfde daarvan, zodat zijn drempel op 1× blijft. Bleef het lange venster op 3 dagen, dan zou de drempel onder 1× zakken en zou de regel afgaan bij een SLO die op koers ligt om zijn doel te halen.

| Venster van de SLO | Drempel Slow leak | Lang venster | Kort venster |
| --- | --- | --- | --- |
| 7 dagen | 1× | 16.8 uur | 84 minuten |
| 28 dagen | 1× | 2.8 dagen | 5.6 uur |
| 30 dagen | 1× | 3 dagen | 6 uur |
| 90 dagen | 3× | 3 dagen | 6 uur |

SLO's met een kalendermaand krijgen de waarden van 30 dagen. De regels gebruiken de standaardtitel en -beschrijving, lossen hun waarschuwingen automatisch op en voegen geen eigenaren of labels toe. Geen ervan meldt een incident, dus een upgrade van OneUptime begint nooit voor u incidenten te melden. Bewerk ze, verwijder ze of voeg uw eigen regels toe.

### De aanbevolen regels toevoegen aan een bestaande SLO

SLO's die zijn aangemaakt voordat Slow leak bestond, hebben alleen Fast burn en Slow burn: een upgrade van OneUptime voegt nooit een regel toe die uit zichzelf waarschuwingen zou gaan geven. Zolang een SLO een van de drie standaardregels mist, noemt zijn pagina **Verbruikssnelheidsregels** ze in een mededeling boven de tabel. Klik in de mededeling op de knop **Aanbevolen regels toevoegen** om precies te zien wat hij toevoegt, afgestemd op het venster van de SLO, en bevestig. Hij voegt alleen de ontbrekende regels toe, en nog een keer klikken voegt niets toe.

Een regel telt als al aanwezig wanneer de SLO een regel met dezelfde naam heeft, of een met hetzelfde lange venster, of die nu aan of uit staat. Een standaardregel die u hebt hernoemd of bijgesteld, wordt dus nooit twee keer toegevoegd. Wilt u een standaardregel niet, houd de regel dan en schakel hem uit in plaats van hem te verwijderen; dan biedt de melding hem niet meer aan. U hebt toestemming nodig om SLO-regels voor verbruikssnelheid aan te maken. Elke regel die de knop toevoegt, wordt in de feed van de SLO gepubliceerd en vastgelegd in zijn auditlogboeken, net als een regel die u zelf aanmaakt.

### Ze aan veel SLO's tegelijk toevoegen

Wilt u veel SLO's de aanbevolen regels geven, begin dan bij de SLO-lijst in plaats van bij de eigen pagina van elke SLO.

:::steps
#### De SLO's selecteren

Open **SLOs** en selecteer de SLO's die u wilt bijwerken. Wilt u alle SLO's meenemen die een filter toont, selecteer dan de hele pagina en daarna alle overeenkomende SLO's die de lijst aanbiedt.

#### De actie Aanbevolen regels toevoegen kiezen

Open **Bulkacties** en kies **Aanbevolen regels toevoegen**.

#### Controleren wat er wordt toegevoegd en bevestigen

Voordat er iets wordt toegevoegd, telt de bevestiging hoeveel van de geselecteerde SLO's elke regel krijgen, afgestemd op hun eigen venster. Krijgen SLO's met verschillende vensters een regel in verschillende varianten, zoals Slow leak bij een SLO met een venster van 7 dagen en bij een met 30 dagen, dan toont ze elke variant met zijn drempel, zijn vensters en de SLO's die hem krijgen. Ze vermeldt ook hoeveel SLO's alle aanbevolen regels al hebben en hoeveel er niet konden worden gelezen. Klik op **Aanbevolen regels toevoegen** om ze toe te voegen.
:::

Elke SLO krijgt alleen de regels die hij mist, precies zoals zijn eigen pagina **Verbruikssnelheidsregels** ze zou toevoegen: met dezelfde controle van wat als al aanwezig telt, en voor elke regel een feeditem en een vermelding in de auditlogboeken. Het resultaat zegt per SLO of er regels zijn toegevoegd, of hij alle aanbevolen regels al had, of dat hij niet is gewijzigd en waarom, bijvoorbeeld bij een SLO die u niet mag wijzigen. Een SLO die niet wordt gewijzigd, houdt de andere nooit tegen, en de actie nog eens uitvoeren op dezelfde SLO's voegt niets toe. Gearchiveerde SLO's staan niet in de lijst en krijgen de regels nooit aangeboden, omdat ze niet worden geëvalueerd: haal een SLO eerst uit het archief.

Scripts kunnen hetzelfde doen via de API, met een [API-sleutel](/docs/api-reference/api-reference) van het project. De verzoeken voor één SLO verwachten `{ "serviceLevelObjectiveId": "..." }` en antwoorden met de regels in `rules`. De bulkverzoeken verwachten `{ "serviceLevelObjectiveIds": ["..."] }`, maximaal 100 SLO's per verzoek, en antwoorden met één item per SLO in `results`, in de gevraagde volgorde:

| Verzoek | Wat het doet |
| --- | --- |
| `POST /api/service-level-objective-burn-rate-rule/recommended-rules` | Toont de aanbevolen regels die de SLO mist. Het schrijft niets weg. |
| `POST /api/service-level-objective-burn-rate-rule/recommended-rules/add` | Voegt ze toe en toont wat het heeft toegevoegd. Opnieuw vragen voegt niets toe. |
| `POST /api/service-level-objective-burn-rate-rule/recommended-rules/bulk` | Zegt wat elke SLO mist: `Missing` met de regels, `NothingMissing` of `Refused` voor een SLO die u niet mag lezen. Het schrijft niets weg. |
| `POST /api/service-level-objective-burn-rate-rule/recommended-rules/bulk/add` | Voegt toe wat elke SLO mist, de ene SLO na de andere: `Added` met de regels, `NothingMissing`, `Refused` of `Failed` met de regels die waren toegevoegd voordat het misging. Opnieuw vragen voegt alleen toe wat nog ontbreekt. |

## Een regel maken of bewerken

U hebt toestemming nodig om SLO-regels voor verbruikssnelheid aan te maken.

:::steps
### Burn Rate Rules openen

Open de SLO, ga naar **Verbruikssnelheidsregels** in de sectie **Regels** van het zijmenu en klik op **SLO-verbruikssnelheidsregel aanmaken**, of bewerk een van de standaardregels.

### De regel een naam geven

Vul onder **Regel** een **Naam** in, zoals "Fast burn". Een nieuwe regel staat aan; zet later **Ingeschakeld** uit op het bewerkformulier als hij niet meer mag afgaan.

### Het verbruiksvenster instellen

Stel onder **Verbruiksvenster** de **Drempel voor verbruikssnelheid** in (bijvoorbeeld `14.4`), de **Lang venster (minuten)** en de **Kort venster (minuten)**, en eventueel de **Onderdrukking van opnieuw afgaan (minuten)**. De regel van een SLO voor aanvragen heeft ook een **Minimaal aantal aanvragen**, bijvoorbeeld `100`: de regel slaat een lang venster over dat minder aanvragen bevat dan dat. De regel van een SLO voor een metriek heeft op dezelfde manier een **Minimaal aantal gebeurtenissen**, in gebeurtenissen van zijn metriek.

### Kiezen wat hij meldt

Beantwoord onder **Wat het meldt** de vraag **Wanneer hij afgaat**: **Een waarschuwing maken**, de standaard, **Een incident melden** of **Beide**. **SLO-eigenaren als eigenaren toevoegen** maakt de eigenaren van de SLO ook eigenaar van alles wat de regel aanmaakt.

### De waarschuwing en het incident beschrijven

De stappen **Waarschuwing** en **Incident** verschijnen alleen voor wat de regel meldt. Elk heeft een titel en een ernst, en ingeklapte secties: **Beschrijving**, **Eigendom & labels**, **Bereikbaarheid** en **Meer velden**, met automatisch oplossen, privacy en herstelnotities. Nieuwe regels beginnen met de standaardtitel en -beschrijving, klaar om te bewerken. Klik in de laatste stap op **SLO-verbruikssnelheidsregel aanmaken**.
:::

OneUptime controleert de getallen van een regel als u hem opslaat:

| Instelling | Moet zijn |
| --- | --- |
| **Drempel voor verbruikssnelheid** | Groter dan 0. |
| **Kort venster (minuten)** | Groter dan 0. |
| **Lang venster (minuten)** | Langer dan het korte venster. |
| **Onderdrukking van opnieuw afgaan (minuten)** | 0 of meer. Leeg betekent de lengte van het lange venster. |
| **Minimaal aantal aanvragen** | Een geheel getal, 0 of meer. Leeg betekent geen minimum. |
| **Minimaal aantal gebeurtenissen** | Een geheel getal, 0 of meer. Leeg betekent geen minimum. |

Elk antwoord op **Wanneer hij afgaat** opent iets. De API weigert een regel die geen waarschuwing zou maken en geen incident zou melden, omdat hij bij elke evaluatie zou worden gecontroleerd zonder ooit iets te melden.

De regeltabel toont voor elke regel de drempel, de vensters en de onderdrukking, wat hij meldt (en of de waarschuwing of het incident alleen met de hand wordt opgelost, of privé is), de ernstniveaus, het bereikbaarheidsbeleid, de eigenaren en de labels. Voor een SLO voor aanvragen toont hij ook het minimum van elke regel onder de vensters.

> [!TIP]
> Een goed begin: houd de drie standaardregels, stuur de regel voor snel verbruik met een hoge ernst naar uw bereikbaarheidsbeleid dat mensen oproept, laat de regel voor langzaam verbruik een waarschuwing met lagere ernst geven voor kantooruren, en laat de regel voor een langzaam lek een ticket blijven voor het verantwoordelijke team. Werkt uw team met incidenten, kies dan **Een incident melden** voor de regel voor snel verbruik, of **Beide** om ook een waarschuwing te krijgen.

## Wat een regel meldt

|  | **Waarschuwing** | **Incident** |
| --- | --- | --- |
| Geopend door | **Een waarschuwing maken**, de standaard, of **Beide** | **Een incident melden** of **Beide** |
| Wat het is | Het lichte signaal: komt in de lijst met waarschuwingen. | Het zware signaal: krijgt een incidentnummer en start het hele responsproces. |
| Titel en beschrijving | Eigen, of de standaardtekst | Eigen, of de standaardtekst |
| Ernst | **Ernst van waarschuwing**: de hoogste van het project als leeg | **Ernst van incident**: de hoogste van het project als leeg |
| Escalatie | **Bereikbaarheidsbeleid voor waarschuwingen** | **Bereikbaarheidsbeleid voor incidenten** |
| Eigenaren en labels | **Eigenaren van de waarschuwing** en **Waarschuwingslabels** | **Eigenaren van het incident** en **Incident-labels** |
| Privé | Uit | Uit |
| Automatisch oplossen | Aan | Aan |
| Statuspagina's | Nooit gepubliceerd | Nooit gepubliceerd |

Omdat elk apart wordt ingesteld, kunt u een korte waarschuwing naar het rooster van het verantwoordelijke team sturen en een uitgebreid incident naar uw rooster voor grote incidenten. Ze leven ook apart: elk wordt op zichzelf ontdubbeld, opgelost en onderdrukt, dus het incident oplossen zet de onderdrukking van de waarschuwing niet terug, en andersom.

### De SLO is een getroffen resource

Elke waarschuwing en elk incident dat een regel voor verbruikssnelheid aanmaakt, toont zijn SLO onder **Getroffen resources** en linkt ernaartoe. Het filter **Getroffen resources** van de lijsten met waarschuwingen en incidenten beperkt ze tot één SLO, en de pagina's **Waarschuwingen** en **Incidenten** van de SLO tonen ze, met badges in het zijmenu die de open items tellen. OneUptime legt deze koppeling zelf, en het bewerken van de waarschuwing of het incident haalt haar nooit weg.

### Incidenten voor verbruikssnelheid blijven intern

Een foutbudget dat snel opraakt, is een signaal voor engineering, geen gemelde storing. Een incident voor verbruikssnelheid wordt nooit op statuspagina's getoond en informeert nooit abonnees van statuspagina's. Het is ook niet aan monitoren gekoppeld, omdat het oplossen ervan anders precies de statusgeschiedenis van de monitoren zou herschrijven waaruit de SLO wordt gemeten.

Lost u zo'n incident met de hand op, dan meldt niets het opnieuw totdat het verbruik is hersteld en de regel echt weer afgaat, zodat u nooit tegen de regel hoeft te vechten terwijl u aan een incident werkt.

## Wat elke waarschuwing en elk incident zegt

Nieuwe regels beginnen met de standaardtitel en -beschrijving, zowel bij de waarschuwing als bij het incident. Maak een titel of beschrijving leeg om terug te gaan naar de standaardtekst. De standaardtitel is:

```text
SLO burn rate: {{sloName}} — {{ruleName}}
```

De standaardbeschrijving noemt de regel, geeft de verbruikssnelheid van beide vensters tegenover de drempel en het resterende foutbudget.

Om uw eigen tekst te schrijven, gebruikt u sjabloonvariabelen in de titel, de beschrijving en de herstelnotities. Elk van die velden toont ze onder **Sjabloonvariabelen**: klik op een variabele om haar op de cursor in te voegen, of typ `{{` in het veld en kies er een. De beschrijving en de herstelnotities hebben ook **Variabele invoegen** in hun werkbalk. De variabelen worden ingevuld als de regel afgaat:

| Variabele | Wat erin staat | Voorbeeld |
| --- | --- | --- |
| `{{sloName}}` | Naam van de SLO. | `Checkout availability` |
| `{{sloId}}` | ID van de SLO. | `b7f4c2d8-1f3e-4a5b-9c6d-7e8f9a0b1c2d` |
| `{{sloLink}}` | Link naar de SLO in het OneUptime-dashboard. | `https://oneuptime.com/dashboard/project-id/slos/slo-id` |
| `{{sloStatus}}` | Status van de SLO na deze evaluatie. | `At Risk` |
| `{{ruleName}}` | Naam van de regel voor verbruikssnelheid die afging. | `Fast burn` |
| `{{burnRateThreshold}}` | De drempel voor verbruikssnelheid van de regel (een veelvoud van het houdbare tempo). | `14.4` |
| `{{longWindowBurnRate}}` | Verbruikssnelheid gemeten over het lange venster van de regel. | `21.5` |
| `{{shortWindowBurnRate}}` | Verbruikssnelheid gemeten over het korte venster van de regel. | `36` |
| `{{longWindowInMinutes}}` | Lengte van het lange venster van de regel, in minuten. | `60` |
| `{{shortWindowInMinutes}}` | Lengte van het korte venster van de regel, in minuten. | `5` |
| `{{targetPercentage}}` | Het doel van de SLO, als percentage. | `99.9` |
| `{{currentSliPercentage}}` | De SLI gemeten over het compliancevenster van de SLO, als percentage. | `99.87` |
| `{{errorBudgetRemainingPercentage}}` | Aandeel van het foutbudget dat nog beschikbaar is, als percentage. Negatief als het budget is overschreden. | `42.5` |
| `{{errorBudgetRemaining}}` | Foutbudget dat nog beschikbaar is, als duur, of voor een SLO voor aanvragen als de mislukte of trage aanvragen die het nog toestaat. Begint met een minteken als het budget is overschreden. | `18m 22s` |
| `{{errorBudgetRemainingMinutes}}` | Foutbudget dat nog beschikbaar is, in minuten. Leeg voor een SLO voor aanvragen, waarvan het budget in aanvragen wordt geteld. | `18.37` |
| `{{windowDescription}}` | Het compliancevenster van de SLO, in woorden. | `rolling 30-day window` |
| `{{policyTier}}` | Naam van het niveau van het foutbudgetbeleid waarin de SLO na deze evaluatie zit. "None" als hij in geen enkel niveau zit. | `Reliability first` |
| `{{policyTierThresholdPercentage}}` | Drempel voor het resterende budget van dat niveau, als percentage. Leeg als de SLO in geen enkel niveau zit. | `25` |
| `{{policyTierWhatWeDo}}` | Wat het team in dat niveau heeft afgesproken, zoals het op het niveau staat. Leeg als de SLO in geen enkel niveau zit. | `Only reliability work and critical fixes ship.` |

Zo wordt de titel `{{ruleName}}: {{sloName}} is burning {{longWindowBurnRate}}x` bijvoorbeeld `Fast burn: Checkout availability is burning 21.5x`.

:::details Hoe variabelen worden ingevuld
- Getallen worden afgerond op twee decimalen.
- Spaties binnen de accolades zijn geen probleem: `{{ sloName }}` werkt.
- Een verkeerd gespelde variabele blijft precies zoals ze is, zodat een typfout in de waarschuwing zichtbaar wordt in plaats van stilletjes te verdwijnen.
- Titels mogen 500 tekens lang zijn, beschrijvingen en herstelnotities 50.000. Een titel die na het invullen van variabelen langer is dan 500 tekens, wordt op één regel gezet en met een beletselteken ingekort, zodat de waarschuwing of het incident toch wordt aangemaakt.
- Kan de link naar de SLO niet worden opgebouwd als de regel afgaat, dan blijft `{{sloLink}}` leeg en wordt de waarschuwing of het incident toch aangemaakt.
:::

## Eigenaren, labels en privacy

- **Eigenaren van de waarschuwing** en **Eigenaren van het incident** zijn mensen en teams, gekozen uit één lijst met **Eigenaar toevoegen**. Ze worden toegevoegd aan de waarschuwing of het incident zodra die wordt aangemaakt, en krijgen een melding. Mensen moeten lid van het project zijn.
- **SLO-eigenaren als eigenaren toevoegen** voegt ook de eigenaren van de SLO, zijn eigenaarsgebruikers en de leden van zijn eigenaarsteams, toe aan alles wat de regel aanmaakt. De eigenaren van de SLO horen al over de statuswijzigingen van de SLO zelf, dus dit kan ze twee keer informeren. Het staat standaard uit.
- Elke eigenaar wordt één keer toegevoegd: een gebruiker die al eigenaar van de waarschuwing of het incident is, bijvoorbeeld via de eigenaarsregels van het project, of die in een toegevoegd eigenaarsteam zit, wordt niet nog eens toegevoegd.
- **Waarschuwingslabels** en **Incident-labels** worden aan de waarschuwing of het incident toegevoegd, zodat filters, eigenaarsregels en meldingsregels voor de werkruimte erop kunnen letten.
- Een privé-waarschuwing of -incident is alleen zichtbaar voor de eigenaren, Projectbeheerders en Projecteigenaren.

Labels, eigenaarsteams en bereikbaarheidsbeleid moeten bij het project van de SLO horen.

## Oplossen en onderdrukken van nieuwe meldingen

- **Oplossen volgt het lange venster.** Met automatisch oplossen aan (de standaard) lost OneUptime de waarschuwing en het incident van een regel op zodra de verbruikssnelheid van het lange venster onder de drempel zakt. Oplossen op het korte venster zou heen en weer springen: een terugkerende storing zou na vijf rustige minuten worden opgelost en de hele nacht opnieuw mensen oproepen.
- **Automatisch oplossen uit.** Zet **Waarschuwing automatisch oplossen** of **Incident automatisch oplossen** uit en dat record blijft open tot iemand het oplost, ook nadat het verbruik is hersteld. De regel opent er geen tweede bovenop, en zodra het met de hand is opgelost en het lange venster onder de drempel zit, kan de regel na zijn onderdrukking weer afgaan.
- **Onderdrukking van nieuwe meldingen.** Nadat een record is opgelost, meldt de regel dat soort record niet opnieuw tijdens de onderdrukkingsperiode, standaard de lengte van het lange venster. Zo krijgt een systeem dat herstelt de tijd om te herstellen zonder mensen op te roepen voor de ruis die overblijft. Slow leak wordt aangemaakt met 24 uur in plaats van zijn lange venster van 3 dagen, zodat een lek dat terugkomt de volgende dag weer wordt gesignaleerd.

Sommige wijzigingen lossen altijd op wat een regel heeft geopend, wat de instellingen voor automatisch oplossen ook zeggen, zodat niets blijft escaleren voor een regel die het niet meer kan rechtvaardigen:

- **Wanneer hij afgaat** zo wijzigen dat de waarschuwing of het incident wegvalt, sluit wat die uitvoer had geopend;
- de regel uitzetten of verwijderen;
- de evaluatie van de SLO uitzetten, de SLO archiveren of verwijderen;
- de SLO die naar **Wachten**, **Gepauzeerd** of **Verkeerd geconfigureerd** gaat, omdat hij dan niets meet;
- de regel die zijn drempel of vensters kwijtraakt, of de SLO die geen volledig lang venster aan geschiedenis meer heeft.

## Gepland onderhoud

Terwijl een monitor van de SLO in een lopende onderhoudsgebeurtenis zit, geven zijn regels voor verbruikssnelheid geen waarschuwingen en melden ze geen incidenten: gepland werk mag niemand oproepen. Wat de regels al hadden geopend, wordt nog steeds gewoon opgelost. De tijd telt nog steeds mee voor het foutbudget, volgens de downtime-statussen van de SLO, als de gebeurtenis haar monitoren in een eigen status zet (**Monitorstatus wijzigen naar**). Een gebeurtenis die ze in geen enkele status zet, laat hun tijd weg uit de SLO, zoals tijd met bewaking uit: die verbruikt geen budget en telt ook niet als goed.

## De feed van de SLO

De **Feed** van de SLO publiceert elke waarschuwing die een regel geeft en elk incident dat hij meldt, met een link en de verbruikssnelheden die het verklaren, en wanneer elk wordt opgelost, automatisch of met de hand. Een record dat de regel weer oppakt omdat het nog open was, wordt niet twee keer gepubliceerd. Het aanmaken, bewerken en verwijderen van een regel wordt ook gepubliceerd, en vastgelegd in de **Auditlogboeken** van de SLO. Zie [SLO-feed en auditlogboeken](/docs/slo/feed-and-audit-logs).

## Problemen oplossen

:::details Een regel ging niet af direct nadat de SLO was aangemaakt
Een regel gaat pas af als de SLO een volledig lang venster aan bewakingsgeschiedenis heeft: een uur voor de standaardregel voor snel verbruik, zes uur voor die voor langzaam verbruik en drie dagen voor die voor een langzaam lek, of een tiende van het venster van de SLO als dat korter is dan 30 dagen.
:::

:::details Een waarschuwing werd opgelost terwijl de storing nog bezig was
Automatisch oplossen volgt het lange venster: zodra de verbruikssnelheid van het lange venster onder de drempel zakt, wordt de waarschuwing opgelost. Geef de regel een langer lang venster, of zet **Waarschuwing automatisch oplossen** uit en los de waarschuwing met de hand op.
:::

:::details Niets ging af tijdens een onderhoudsgebeurtenis
Regels voor verbruikssnelheid blijven stil terwijl een van de monitoren van de SLO in een lopende onderhoudsgebeurtenis zit. De downtime telt nog steeds mee voor het budget als de gebeurtenis haar monitoren in een eigen status zet; zonder status wordt hun tijd uit de SLO weggelaten.
:::

:::details Is er een minimaal aantal metingen?
Niet voor SLO's die worden gemeten aan de beschikbaarheid van monitoren. Beschikbaarheid wordt in seconden gemeten, dus elke seconde van het venster is een meting en er is geen geval met weinig verkeer om tegen te beschermen. De regel van een SLO voor aanvragen heeft er wel een: stel zijn **Minimaal aantal aanvragen** in, en de regel slaat een lang venster met minder aanvragen dan dat over, zodat een rustig uur met één mislukte aanvraag op vijf niemand oproept.
:::

## Volgende stappen

:::cards
- [Foutbudgetten](/docs/slo/error-budget): Wat het budget is en hoelang het meegaat.
- [Foutbudgetbeleid](/docs/slo/error-budget-policy): Handel naar hoeveel budget er over is, niveau voor niveau.
- [Escalatieregels](/docs/on-call/escalation-rules): Wie wordt opgeroepen, en in welke volgorde.
- [SLO-feed en auditlogboeken](/docs/slo/feed-and-audit-logs): Elke waarschuwing en elk incident dat een regel geeft.
:::
