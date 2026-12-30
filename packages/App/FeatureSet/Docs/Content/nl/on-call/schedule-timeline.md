# Tijdlijn van bereikbaarheidsschema's

De tijdlijn van bereikbaarheidsschema's toont alle bereikbaarheidsschema's van uw project in één raster per week of per maand: een rij per schema, een kolom per dag. Hij beantwoordt "wie heeft er deze week dienst in mijn team, of in de hele organisatie?" zonder elk schema te openen.

De diensten op de tijdlijn zijn dezelfde waarmee OneUptime mensen oproept, inclusief overrides van gebruikers: de tijdlijn, de escalatieregels en de agendafeeds lezen ze allemaal van dezelfde plek.

```mermaid title="Eén set diensten achter de tijdlijn, het oproepen en de agendafeeds"
flowchart TB
    subgraph setup["Elk schema"]
        direction LR
        layers["Lagen en rotaties"]
        overrides["Overrides van gebruikers"]
    end
    layers --> shifts["Wie er dienst<br/>heeft, en wanneer"]
    overrides --> shifts
    shifts --> timeline["Tijdlijn van<br/>bereikbaarheidsschema's"]
    shifts --> paging["Escalatieregels<br/>roepen hen op"]
    shifts --> feeds["Agendafeeds"]
```

## De tijdlijn openen

- **Bereikbaarheid** > **Tijdlijn van bereikbaarheidsschema's** toont elk schema dat u kunt zien, gegroepeerd per eigenaarsteam. Op **Bereikbaarheidsschema's** opent **Tijdlijn van bereikbaarheidsschema's** in het menu **⋯** dezelfde pagina.
- **Teams** > een team > **Bereikbaarheidsschema's** toont alleen de schema's van dat team.

Een team is eigenaar van een schema wanneer het op de pagina **Eigenaren** van het schema staat. Schema's zonder eigenaarsteam staan gegroepeerd onder **Geen eigenaarteam**. Zet **Groeperen op team** uit om alle schema's in één lijst te zien, gesorteerd op naam.

## Het raster lezen

| Op het raster | Wat het betekent |
| --- | --- |
| Een balk | Een dienst: wie er dienst heeft, van wanneer tot wanneer. Een persoon heeft in elk schema dezelfde kleur. |
| Een vervaagde balk | Een dienst in het verleden. |
| Een balk met **⇄** | Een override: iemand neemt een dienst over. De smalle baan eronder noemt de persoon wiens dienst wordt overgenomen, doorgestreept. |
| Een dunne balk met de naam van een beleid | Verschillende bereikbaarheidsbeleidsregels gebruiken dit schema en dat beleid heeft een eigen override: het roept deze persoon op, terwijl de andere oproepen wie er op de rij dienst heeft. |
| Een gearceerd amberkleurig blok | Een dekkingsgat: niemand heeft dienst. Een waarschuwing die naar dat schema escaleert, roept dan niemand op. Een schema dat alleen de actieve uren van zijn lagen dekt, heeft alleen binnen die uren gaten. Klik erop en kies **Roosterlagen bewerken** om het te vullen: een overschrijving verandert alleen wie een dienst heeft, en een gat heeft er geen. |
| De rode lijn | Nu. |
| De regel onder de naam van een schema | Wie er nu dienst heeft, of **Nu niemand bereikbaar**. Een schema buiten zijn [bereikbaarheidsuren](/docs/on-call/schedules#bereikbaarheidsuren) toont **Buiten diensttijd**. |

Beweeg de muis over een balk of een gat, of ga er met het toetsenbord naartoe, voor de details.

Onder het raster toont **Bereikbaar deze week** (**Bereikbaar deze maand** in de maandweergave) iedereen die in de periode dienst heeft. Beweeg de muis over een naam om te zien hoe lang die persoon dienst heeft, en in hoeveel schema's.

## De periode en de tijdzone wijzigen

- Wissel tussen **Week** en **Maand**, blader met de pijlen en ga terug met **Vandaag**.
- Tijden worden in uw eigen tijdzone getoond. De tijdzoneknop opent **Tijdlijn bekijken in tijdzone**, dat de tijdlijn in een andere zone toont zonder te veranderen wanneer iemand dienst heeft: elk schema draagt de dienst nog steeds over in zijn eigen tijdzone.
- De tijdlijn beslaat 180 dagen terug en 365 dagen vooruit.

> [!NOTE]
> Eerdere diensten worden opnieuw berekend uit de huidige instellingen van elk schema, dus ze tonen de rotatie zoals die nu is ingesteld, wat kan verschillen van wie destijds echt is opgeroepen. Voor de uren die mensen echt dienst hadden, gebruikt u **Bereikbaarheid** > **Rapporten** > **Bereikbaarheidstijd gebruiker**. Zie [Bereikbaarheidstijd gebruiker](/docs/on-call/readiness#bereikbaarheidstijd-gebruiker).

## Een schema of een persoon vinden

- **Zoeken** vindt namen van schema's, namen van teams en de mensen die dienst hebben.
- Het teamfilter beperkt de weergave tot één team of tot **Mijn teams**; **Schema's waarin ik sta** houdt alleen de schema's over waar u deel van uitmaakt.
- Klik boven het raster op **met nu niemand bereikbaar** of **met gaten in de dekking deze week** (**met gaten in de dekking deze maand** in de maandweergave) om alleen die schema's te zien. Klik er nogmaals op om ze allemaal te zien. Een schema dat buiten diensttijd is, telt bij geen van beide mee.
- Klik op een persoon onder het raster, of op een van diens balken, om al diens diensten te markeren. **Markering wissen** maakt dat ongedaan, en **Filters wissen** zet de zoekopdracht en de filters terug.

## Wie wat ziet

| Geldt voor | Regel |
| --- | --- |
| Machtigingen | Dezelfde machtigingen en labelbeperkingen als **Bereikbaarheidsschema's**, plus de machtiging om lagen van schema's te lezen. |
| Overrides | Wiens dienst een override overneemt, ziet alleen wie overrides van gebruikers mag lezen. Voor de dunne balk van een beleid is ook het recht nodig om dat beleid te lezen. Alle anderen zien nog steeds wie er dienst heeft. |
| Aantal schema's | Tot 250 schema's tegelijk, gesorteerd op naam. De pagina **Bereikbaarheidsschema's** van een team beperkt het tot de schema's van dat team. |
| Abonnement | Op OneUptime Cloud heeft de tijdlijn het abonnement **Growth** nodig, net als bereikbaarheidsschema's. |

## Volgende stappen

:::cards
- [Bereikbaarheidsschema's](/docs/on-call/schedules): Stel in wie elkaar afwisselen, de lagen en de diensturen.
- [Agendafeeds](/docs/on-call/calendar-feeds): Zet uw diensten in Google Agenda, Outlook of Apple Agenda.
- [Escalatieregels](/docs/on-call/escalation-rules): Bepaal wie elk niveau van een bereikbaarheidsbeleid oproept.
:::
