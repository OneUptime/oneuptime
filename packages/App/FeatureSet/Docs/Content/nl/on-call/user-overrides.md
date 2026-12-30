# Gebruikersoverschrijvingen

Terwijl iemand afwezig is, stuurt een gebruikersoverschrijving de oproepen die die persoon zouden bereiken naar degene die vervangt, voor een vaste periode. Is niemand als vervanger genoemd, dan slaat ze de persoon in plaats daarvan over: elke beurt van die persoon in een bereikbaarheidsrooster gaat naar de volgende persoon in de rotatie. Gebruik er een voor een vakantie, een ziektedag of een geruilde dienst.

:::cards
- [Hoe een overschrijving een oproep verandert](#hoe-een-overschrijving-een-oproep-verandert): Wie in plaats daarvan wordt opgeroepen, en wanneer.
- [Een overschrijving toevoegen](#een-overschrijving-toevoegen): Wie afwezig is, wie vervangt, vanaf wanneer en tot wanneer.
- [Een overschrijving bewerken](#een-overschrijving-bewerken): Wijzigen wie vervangt, of wanneer ze begint en eindigt.
- [Een overschrijving eerder beëindigen](#een-overschrijving-eerder-beëindigen): Iemand terughalen voordat de overschrijving eindigt.
- [Eén rooster, één beleid of elk beleid](#eén-rooster-één-beleid-of-elk-beleid): Waar je een overschrijving toevoegt, en welke voorgaat.
- [Andere manieren om er een toe te voegen](#andere-manieren-om-er-een-toe-te-voegen): Vanuit een rooster en vanuit je komende diensten.
:::

## Hoe een overschrijving een oproep verandert

```mermaid title="Wat een overschrijving met een oproep doet"
flowchart TB
    page["Een regel roept<br/>iemand op"] --> away{"Is er voor die persoon<br/>een overschrijving?"}
    away -->|"Nee"| them["Die persoon wordt<br/>opgeroepen"]
    away -->|"Ja"| cover{"Noemt die<br/>een vervanger?"}
    cover -->|"Ja"| covering["De vervanger wordt<br/>in de plaats opgeroepen"]
    cover -->|"Nee"| skip["Die persoon wordt<br/>overgeslagen"]
```

Zolang een overschrijving geldt, van haar begin tot haar einde:

- Staat er iemand onder **Wie vervangt?**, dan krijgt die persoon alle oproepen van de afwezige persoon, uit elk rooster, team en elke regel waarvoor de overschrijving geldt. De oproep bereikt de vervanger zoals diens "Hoe ik bereikbaar ben" zegt.
- Is er geen vervanger, dan wordt de persoon overgeslagen. In een bereikbaarheidsrooster gaat elke beurt van die persoon naar de volgende persoon in de rotatie die niet afwezig is; is iedereen in een laag afwezig, dan nemen de lagen eronder het over. Een regel die de persoon direct noemt, of via een team, roept die ook niet op, tenzij de overschrijving alleen voor één rooster geldt, en de uitvoering van het beleid zegt dat die afwezig is, en tot wanneer.
- Overschrijvingen ketenen niet. Is de vervanger zelf ook afwezig, dan wordt toch de vervanger opgeroepen voor de persoon die die vervangt.
- Iemand die is uitgenodigd maar nog geen lid van het project is, kan onder **Wie vervangt?** worden gekozen, maar niets roept diegene op tot de uitnodiging is geaccepteerd, dus tot dan houdt de afwezige persoon dienst en blijft die opgeroepen worden. Het formulier zegt het zodra je diegene kiest, en de regel die de kanalen en de feed van het beleid krijgen ook: "🔁 Added an override on Payments: Ivy covers for @ana from Mon at 9:00 AM to Fri at 5:00 PM, but Ivy hasn't joined the project yet, so @ana is still paged until they do." Begint er een dienst van de afwezige persoon, of begint de overschrijving tijdens zo'n dienst, dan krijgt die persoon te horen dat die dienst heeft, en waarom. Wordt Ivy tijdens de dienst lid, dan neemt Ivy die over, en krijgen beiden dat te horen.

Is de overschrijving voorbij, dan zijn de oproepen weer van de persoon zelf. De **Tijdlijn van bereikbaarheidsroosters**, de lagen van een rooster en de agendafeeds tonen allemaal wie elke vervangen dienst heeft.

## Een overschrijving toevoegen

:::steps
### De overschrijvingen openen

Om iemand in één rooster te vervangen, open je de pagina **Overschrijvingen** van dat rooster en klik je op **Overschrijving toevoegen**. Om iemand in elk bereikbaarheidsbeleid te vervangen, ga je naar **Bereikbaarheid → Roosters → Gebruikersoverschrijvingen**; om iemand in één beleid te vervangen, ga je naar de eigen pagina **Gebruikersoverschrijvingen** van dat beleid, onder **Geavanceerd**. Klik daar op **Gebruikersoverschrijving toevoegen**.

### Zeggen waar de overschrijving geldt

Op de pagina van een rooster staat **Geldt voor** eerst op **Dit rooster**: de overschrijving verandert wie er in dat rooster dienst heeft, ongeacht welk beleid het gebruikt, en in geen ander rooster. Kies **Alle beleidsregels** voor iemand die helemaal afwezig is, of een beleid dat het rooster gebruikt als het alleen om de oproepen uit dat beleid gaat. Een pagina **Gebruikersoverschrijvingen** vraagt niets: de overschrijvingen daar gelden voor elk beleid, of voor het beleid waarvan je de pagina hebt geopend.

### Zeggen wie afwezig is

**Wie is afwezig?** begint bij jou, omdat je eigen vrije tijd vastleggen het meest voorkomt. Kies iemand anders om vervanging voor die persoon te regelen.

### Zeggen wie vervangt

Laat **Wie vervangt?** op **Volgende persoon in de rotatie** staan om de persoon over te slaan, of kies de collega die alle oproepen overneemt. De afwezige persoon wordt niet aangeboden.

### De tijd instellen

**Begint** staat op nu, tenzij je een andere tijd kiest. Zet **Eindigt** op het moment dat de persoon terug is: dat moet na het begin liggen. Klik op **Gebruikersoverschrijving toevoegen**.
:::

Elke overschrijving is een rij: **Afwezig**, **Vervangen door**, **Begint** en **Eindigt**, te filteren op begin en einde. **Vervangen door** toont **Volgende persoon in de rotatie** bij overslaan. De pagina **Overschrijvingen** van een rooster toont elke overschrijving die verandert wie er in dat rooster dienst heeft, en **Geldt voor** zegt voor welk rooster of beleid elke overschrijving is, en wat ze nog meer verandert.

## Een overschrijving bewerken

Klik op **Bewerken** in de rij van een overschrijving, op de pagina **Overschrijvingen** van een rooster, op een van beide pagina's **Gebruikersoverschrijvingen** of in de lijst met gebruikersoverschrijvingen op de pagina **Lagen** van een rooster. Het formulier opent met de overschrijving zoals ze is opgeslagen: wijzig haar en klik op **Wijzigingen opslaan**.

- **Wie vervangt?** kan veranderen tot de overschrijving eindigt. Zet het terug op **Volgende persoon in de rotatie** om de persoon in plaats daarvan over te slaan.
- **Begint** kan verschuiven tot de overschrijving begint, en blijft daarna zoals het is. **Eindigt** kan verschuiven tot de overschrijving eindigt: gebruik **Nu beëindigen** om haar nu te beëindigen. Geen van beide kan naar het verleden worden verschoven.
- **Wie is afwezig?** kan niet veranderen, en waar de overschrijving geldt ook niet. Voeg daarvoor een nieuwe overschrijving toe.

Een overschrijving die is afgelopen, kan niet meer worden gewijzigd: haar **Bewerken** is vergrendeld en zegt waarom. De mobiele app van OneUptime bewerkt overschrijvingen volgens dezelfde regels.

## Een overschrijving eerder beëindigen

Om iemand terug te halen voordat de overschrijving eindigt, klik je op **Nu beëindigen**: in het menu van de rij van de overschrijving op de pagina **Overschrijvingen** van een rooster of op een van beide pagina's **Gebruikersoverschrijvingen**, ernaast in de lijst met gebruikersoverschrijvingen op de pagina **Lagen** van een rooster, of onder **Eindigt** in haar bewerkformulier. Het vraagt eerst en zegt wat er met de resterende tijd gebeurt: wie vervangt, stopt met vervangen, of de persoon wordt niet langer overgeslagen, en vanaf dan zijn de oproepen weer van de persoon zelf. De overschrijving eindigt dan meteen.

**Nu beëindigen** wordt alleen aangeboden zolang een overschrijving loopt: een die nog niet is begonnen, heeft niets te beëindigen, dus verwijder haar in plaats daarvan. De mobiele app beëindigt een lopende overschrijving op dezelfde manier.

## Eén rooster, één beleid of elk beleid

| Toegevoegd onder | Kaart | Geldt voor |
| --- | --- | --- |
| **Overschrijvingen** van een rooster | **Overschrijvingen** | Alleen dat rooster, ongeacht welk beleid het gebruikt |
| **Bereikbaarheid → Roosters → Gebruikersoverschrijvingen** | **Globale gebruikersoverschrijvingen** | Elk bereikbaarheidsbeleid in het project, in elk rooster |
| **Gebruikersoverschrijvingen** van een beleid | **Gebruikersoverschrijvingen van het bereikbaarheidsbeleid** | Alleen dat beleid, in elk rooster dat het gebruikt |

Een overschrijving op een rooster blijft bij dat rooster: elk beleid dat het rooster gebruikt, nu of later, volgt de overschrijving. Ze verandert alleen wie daar dienst heeft, dus een regel die de afwezige persoon direct noemt, of via een team, roept die nog steeds op. Om iemand voor één dienst in één rooster te vervangen, voeg je de overschrijving daar toe: de eigen overschrijving van een beleid verandert elk rooster dat het beleid gebruikt.

Twee overschrijvingen voor dezelfde persoon mogen elkaar niet overlappen op hetzelfde rooster of op hetzelfde beleid, en ook niet als ze allebei globaal zijn. Het formulier, en **Overslaan tot…** in de lagen van een rooster, zeggen het naast de tijden zodra ze zijn gekozen, met **Die vervanging bewerken** om in plaats daarvan die andere te wijzigen. De ene kan eindigen wanneer de volgende begint.

Een overschrijving met een kleiner bereik mag overlappen met een overschrijving met een groter bereik, en gaat voor zolang beide gelden: eerst die van het rooster, dan, voor een oproep uit een beleid, die van dat beleid, en dan een globale. Het formulier zegt het. Een oproep zonder beleid, vanuit een workflow of vanuit chat, volgt de overschrijvingen van geen enkel beleid.

Overschrijvingen die elkaar al vóór deze regel overlapten, blijven zoals ze zijn. Beide krijgen de markering **Overlapt**, die zegt welke wordt gebruikt: een die een vervanger noemt vóór overslaan, dan die die het eerst begint, dan die die het eerst is toegevoegd. Elk van beide kan nog steeds worden ingekort, of beëindigd met **Nu beëindigen**: alleen een wijziging die tijd toevoegt, valt onder de regel.

## Andere manieren om er een toe te voegen

- Vanuit een rooster: klap op de pagina **Lagen** van een rooster een laag open en klik op **Overslaan tot…** naast een persoon. Dat opent hetzelfde formulier voor dat rooster, met die persoon afwezig en de rotatie als vervanger. Zie [Als iemand afwezig is](/docs/on-call/schedules#als-iemand-afwezig-is).
- Vanuit je komende diensten: **Vervanging regelen** bij een van je diensten, onder **Gebruikersinstellingen → Profiel en agenda → Agendafeed**, opent het formulier op het rooster van die dienst, met jou afwezig voor de tijden ervan, zodat alleen **Wie vervangt?** nog overblijft. Zie [Komende diensten en vervanging](/docs/on-call/calendar-feeds#komende-diensten-en-vervanging).

Verlaat iemand het project, dan wordt elke overschrijving die die persoon noemt en nog niet voorbij is verwijderd, aan beide kanten.

## Wie overschrijvingen mag toevoegen

**Projecteigenaar**, **Projectbeheerder**, **Projectlid**, **Bereikbaarheidsbeheerder** en **Bereikbaarheidslid** mogen overschrijvingen toevoegen, bewerken en verwijderen; **Kijker** en **Bereikbaarheidskijker** mogen ze zien. In een aangepaste rol heten de rechten **Create On-Call Policy User Override**, **Edit On-Call Policy User Override**, **Delete On-Call Policy User Override** en **Read On-Call Policy User Override**. Op de **Tijdlijn van bereikbaarheidsroosters** zien alleen mensen die overschrijvingen mogen lezen wiens dienst wordt vervangen.

Een overschrijving op een rooster of op een beleid volgt het bereik daarvan. Geef een team **Bereikbaarheidslid**, beperkt tot wat het bezit of tot zijn label, en zijn leden voegen alleen op die roosters en dat beleid overschrijvingen toe en bewerken en verwijderen ze alleen daar. Een globale overschrijving geldt voor elk beleid, ook dat van een ander team, dus het toevoegen, bewerken of verwijderen ervan vraagt het recht voor overschrijvingen over het hele project. Met een smaller recht zijn **Gebruikersoverschrijving toevoegen**, **Bewerken**, **Nu beëindigen** en **Verwijderen** onder **Bereikbaarheid → Roosters → Gebruikersoverschrijvingen** vergrendeld en zeggen ze waarom. De pagina **Overschrijvingen** van een rooster, **Overslaan tot…** in de lagen ervan, **Vervanging regelen** bij je komende diensten en de vervanging in de mobiele app bieden alleen aan waarvoor je overschrijvingen mag toevoegen: het rooster of het beleid dat het gebruikt. Waar je dat voor geen daarvan mag, zijn ze vergrendeld en zeggen ze waarom. Hetzelfde geldt voor de API: een overschrijving zonder `onCallDutyPolicyScheduleId` en zonder `onCallDutyPolicyId` wordt geweigerd voor een recht dat is beperkt tot labels of tot wat een team bezit.

Wil je een team alleen onder zijn eigen mensen vervanging laten regelen, geef het dan **Manage On-Call Policy User Overrides for Own Team**, direct of via een aangepaste rol. Zijn leden voegen dan alleen overschrijvingen toe, bewerken en verwijderen ze alleen, als de persoon die afwezig is en de persoon die vervangt elk in een van hun teams zitten dat dit recht heeft gekregen; hun andere teams tellen niet mee. **Wie is afwezig?** en **Wie vervangt?** tonen alleen de mensen van die teams en zeggen waarom, en **Bewerken**, **Nu beëindigen** en **Verwijderen** zijn vergrendeld, met de reden erbij, bij een overschrijving die iemand anders noemt. **Overslaan tot…** in de lagen van een rooster is vergrendeld naast iedereen anders, met de reden erbij, en de mobiele app toont en vergrendelt op dezelfde manier. Om de overschrijvingen te zien, hebben ze nog steeds **Read On-Call Policy User Override** nodig, of een rol die het heeft, zoals **Bereikbaarheidskijker**. De API, Terraform en de mobiele app volgen dezelfde regel; een API-sleutel zit in geen enkel team en bereikt er niemand mee. Wie ook **Bereikbaarheidslid** heeft, of een ander recht dat iedereen bereikt, wordt er niet door beperkt.

In OneUptime Cloud hebben gebruikersoverschrijvingen het abonnement **Growth** nodig.

## API

Gebruikersoverschrijvingen zijn de resource `/api/on-call-duty-policy-user-override`:

| Veld | Wat het bevat |
| --- | --- |
| `overrideUserId` | De persoon die afwezig is. Verplicht. |
| `routeAlertsToUserId` | De persoon die vervangt. Laat het weg om de persoon in plaats daarvan over te slaan. |
| `startsAt`, `endsAt` | Wanneer de overschrijving begint en eindigt. Beide zijn verplicht, en het einde ligt na het begin. |
| `onCallDutyPolicyScheduleId` | Het rooster waarvoor ze geldt, ongeacht welk beleid het gebruikt. Noem een rooster of een beleid, niet allebei. |
| `onCallDutyPolicyId` | Het beleid waarvoor ze geldt. Laat het rooster en het beleid allebei weg voor een globale overschrijving. |

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-policy-user-override \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "projectId": "<project-id>",
      "overrideUserId": "<away-user-id>",
      "routeAlertsToUserId": "<cover-user-id>",
      "startsAt": "2026-12-22T09:00:00Z",
      "endsAt": "2027-01-05T09:00:00Z"
    }
  }'
```

Een overschrijving waarin de afwezige persoon en de vervanger dezelfde zijn, wordt geweigerd, net als een die eindigt voordat ze begint, of die zowel een rooster als een beleid noemt. Net als een die een andere overschrijving voor dezelfde persoon overlapt op hetzelfde rooster, op hetzelfde beleid, of als ze allebei globaal zijn: de weigering noemt de overschrijving die ze overlapt.

Een overschrijving op een rooster heeft geen `onCallDutyPolicyId`, net als een globale. Wil je alleen de globale zien, vraag dan de overschrijvingen op die geen `onCallDutyPolicyId` en geen `onCallDutyPolicyScheduleId` hebben.

Om een overschrijving te wijzigen, stuur je `PUT /api/on-call-duty-policy-user-override/<override-id>` met de velden die veranderen in `data`: `routeAlertsToUserId` (`null` om de persoon in plaats daarvan over te slaan), `startsAt` en `endsAt`. `overrideUserId`, `onCallDutyPolicyScheduleId` en `onCallDutyPolicyId` kunnen niet veranderen. Een afgelopen overschrijving kan niet worden gewijzigd, net zomin als het begin van een die al is begonnen, en een gewijzigde tijd kan niet naar het verleden worden verschoven.

Om een lopende overschrijving te beëindigen, stuur je `POST /api/on-call-duty-policy-user-override/<override-id>/end-now`. Ze eindigt volgens de klok van de server, en het antwoord geeft haar nieuwe `endsAt`. Een die nog niet is begonnen, of al is afgelopen, wordt geweigerd.

## Probleemoplossing

:::details De persoon op vakantie werd toch opgeroepen
Controleer waar de overschrijving geldt. Een overschrijving op een rooster geldt alleen voor de diensten van de persoon in dat rooster, en een op de pagina **Gebruikersoverschrijvingen** van een beleid geldt alleen voor dat beleid, dus de andere roepen de persoon nog steeds op: voeg de overschrijving toe onder **Bereikbaarheid → Roosters → Gebruikersoverschrijvingen** om de persoon overal te vervangen. Controleer ook **Begint** en **Eindigt**: tijden staan in jouw tijdzone.
:::

:::details Iemand in één rooster vervangen veranderde ook een ander rooster
De overschrijving stond op een beleid, of was globaal: in beide gevallen verandert ze elk rooster dat ze bereikt. Verwijder haar, of beëindig haar met **Nu beëindigen**, en voeg er een toe op de pagina **Overschrijvingen** van het rooster, waar **Geldt voor** eerst op **Dit rooster** staat.
:::

:::details De vervanger werd ook niet opgeroepen
Die wordt bereikt via de eigen "Hoe ik bereikbaar ben" en geverifieerde methoden. Zoek die persoon op onder **Bereikbaarheid → Gereedheid**, en bekijk de uitvoering in de **Uitvoeringslogboeken** van het beleid.
:::

:::details Ik kan geen overschrijving toevoegen
Daarvoor heb je een van de rollen hierboven nodig, en in OneUptime Cloud het abonnement **Growth**. Een globale overschrijving vraagt de rol over het hele project: is de rol van je team beperkt tot wat het bezit of tot enkele labels, voeg de overschrijving dan toe op de pagina **Overschrijvingen** van het rooster, of op de eigen pagina **Gebruikersoverschrijvingen** van het beleid. **Overslaan tot…**, **Vervanging regelen** en de mobiele app bieden dan alleen het rooster en het beleid aan waarvoor je overschrijvingen mag toevoegen, en zijn vergrendeld waar je dat voor geen daarvan mag.
:::

:::details Een overschrijving kan niet worden opgeslagen omdat ze een andere overlapt
De persoon heeft op een deel van die tijden al een overschrijving: op hetzelfde rooster, op hetzelfde beleid, of een globale als deze ook globaal is. Klik onder **Eindigt** op **Die vervanging bewerken** om in plaats daarvan die te wijzigen, of kies tijden die haar niet overlappen.
:::

## Volgende stappen

:::cards
- [Bereikbaarheidsroosters](/docs/on-call/schedules): Rotaties, lagen en iemand in een laag overslaan.
- [Tijdlijn van bereikbaarheidsroosters](/docs/on-call/schedule-timeline): Elke vervangen dienst in alle roosters bekijken.
- [Agendafeeds](/docs/on-call/calendar-feeds): Vervanging regelen voor een van je eigen diensten.
:::
