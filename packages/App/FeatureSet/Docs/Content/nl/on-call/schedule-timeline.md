# Tijdlijn van bereikbaarheidsroosters

De tijdlijn van bereikbaarheidsroosters toont alle bereikbaarheidsroosters van uw project in één raster per week of per maand: een rij per rooster, een kolom per dag. Hij beantwoordt "wie heeft er deze week dienst in mijn team, of in de hele organisatie?" zonder elk rooster te openen.

De diensten op de tijdlijn zijn dezelfde waarmee OneUptime mensen oproept, inclusief overrides van gebruikers: de tijdlijn, de escalatieregels en de agendafeeds lezen ze allemaal van dezelfde plek.

```mermaid title="Eén set diensten achter de tijdlijn, het oproepen en de agendafeeds"
flowchart TB
    subgraph setup["Elk rooster"]
        direction LR
        layers["Lagen en rotaties"]
        overrides["Overrides van gebruikers"]
    end
    layers --> shifts["Wie er dienst<br/>heeft, en wanneer"]
    overrides --> shifts
    shifts --> timeline["Tijdlijn van<br/>bereikbaarheidsroosters"]
    shifts --> paging["Escalatieregels<br/>roepen hen op"]
    shifts --> feeds["Agendafeeds"]
```

## De tijdlijn openen

- **Bereikbaarheid** > **Tijdlijn van bereikbaarheidsroosters** toont elk rooster dat u kunt zien, gegroepeerd per eigenaarsteam. Op **Bereikbaarheidsroosters** opent **Tijdlijn van bereikbaarheidsroosters** in het menu **⋯** dezelfde pagina.
- **Teams** > een team > **Bereikbaarheidsroosters** toont alleen de roosters van dat team.

Een team is eigenaar van een rooster wanneer het op de pagina **Eigenaren** van het rooster staat. Roosters zonder eigenaarsteam staan gegroepeerd onder **Geen eigenaarteam**. Zet **Groeperen op team** uit om alle roosters in één lijst te zien, gesorteerd op naam.

## Het raster lezen

| Op het raster | Wat het betekent |
| --- | --- |
| Een balk | Een dienst: wie er dienst heeft, van wanneer tot wanneer. Een persoon heeft in elk rooster dezelfde kleur. |
| Een vervaagde balk | Een dienst in het verleden. |
| Een balk met **⇄** | Een override: iemand neemt een dienst over. De smalle baan eronder noemt de persoon wiens dienst wordt overgenomen, doorgestreept. |
| Een dunne balk met de naam van een beleid | Verschillende bereikbaarheidsbeleidsregels gebruiken dit rooster en dat beleid heeft een eigen override: het roept deze persoon op, terwijl de andere oproepen wie er op de rij dienst heeft. |
| Een gearceerd amberkleurig blok | Een dekkingsgat: niemand heeft dienst. Een waarschuwing die naar dat rooster escaleert, roept dan niemand op. Een rooster dat alleen de actieve uren van zijn lagen dekt, heeft alleen binnen die uren gaten. Klik erop en kies **Roosterlagen bewerken** om het te vullen: een overschrijving verandert alleen wie een dienst heeft, en een gat heeft er geen. |
| De rode lijn | Nu. |
| De regel onder de naam van een rooster | Wie er nu dienst heeft, of **Nu niemand bereikbaar**. Een rooster buiten zijn [bereikbaarheidsuren](/docs/on-call/schedules#bereikbaarheidsuren) toont **Buiten diensttijd**. |

Beweeg de muis over een balk of een gat, of ga er met het toetsenbord naartoe, voor de details.

Onder het raster toont **Bereikbaar deze week** (**Bereikbaar deze maand** in de maandweergave) iedereen die in de periode dienst heeft. Beweeg de muis over een naam om te zien hoe lang die persoon dienst heeft, en in hoeveel roosters.

## De periode en de tijdzone wijzigen

- Wissel tussen **Week** en **Maand**, blader met de pijlen en ga terug met **Vandaag**.
- Tijden worden in uw eigen tijdzone getoond. De tijdzoneknop opent **Tijdlijn bekijken in tijdzone**, dat de tijdlijn in een andere zone toont zonder te veranderen wanneer iemand dienst heeft: elk rooster draagt de dienst nog steeds over in zijn eigen tijdzone.
- De tijdlijn beslaat 180 dagen terug en 365 dagen vooruit.

> [!NOTE]
> Eerdere diensten worden opnieuw berekend uit de huidige instellingen van elk rooster, dus ze tonen de rotatie zoals die nu is ingesteld, wat kan verschillen van wie destijds echt is opgeroepen. Voor de uren die mensen echt dienst hadden, gebruikt u **Bereikbaarheid** > **Rapporten** > **Bereikbaarheidstijd gebruiker**. Zie [Bereikbaarheidstijd gebruiker](/docs/on-call/readiness#bereikbaarheidstijd-gebruiker).

## Een rooster of een persoon vinden

- **Zoeken** vindt namen van roosters, namen van teams en de mensen die dienst hebben.
- Het teamfilter beperkt de weergave tot één team of tot **Mijn teams**; **Roosters waarin ik sta** houdt alleen de roosters over waar u deel van uitmaakt.
- Klik boven het raster op **met nu niemand bereikbaar** of **met gaten in de dekking deze week** (**met gaten in de dekking deze maand** in de maandweergave) om alleen die roosters te zien. Klik er nogmaals op om ze allemaal te zien. Een rooster dat buiten diensttijd is, telt bij geen van beide mee.
- Klik op een persoon onder het raster, of op een van diens balken, om al diens diensten te markeren. **Markering wissen** maakt dat ongedaan, en **Filters wissen** zet de zoekopdracht en de filters terug.

## Wie wat ziet

| Geldt voor | Regel |
| --- | --- |
| Machtigingen | Dezelfde machtigingen en labelbeperkingen als **Bereikbaarheidsroosters**, plus de machtiging om lagen van roosters te lezen. |
| Overrides | Wiens dienst een override overneemt, ziet alleen wie overrides van gebruikers mag lezen. Voor de dunne balk van een beleid is ook het recht nodig om dat beleid te lezen. Alle anderen zien nog steeds wie er dienst heeft. |
| Aantal roosters | Tot 250 roosters tegelijk, gesorteerd op naam. De pagina **Bereikbaarheidsroosters** van een team beperkt het tot de roosters van dat team. |
| Abonnement | Op OneUptime Cloud heeft de tijdlijn het abonnement **Growth** nodig, net als bereikbaarheidsroosters. |

## Volgende stappen

:::cards
- [Bereikbaarheidsroosters](/docs/on-call/schedules): Stel in wie elkaar afwisselen, de lagen en de diensturen.
- [Agendafeeds](/docs/on-call/calendar-feeds): Zet uw diensten in Google Agenda, Outlook of Apple Agenda.
- [Escalatieregels](/docs/on-call/escalation-rules): Bepaal wie elk niveau van een bereikbaarheidsbeleid oproept.
:::
