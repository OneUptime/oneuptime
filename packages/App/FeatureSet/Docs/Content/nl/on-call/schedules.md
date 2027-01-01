# Bereikbaarheidsroosters

Een bereikbaarheidsrooster bepaalt wie er op elk moment dienst heeft. Mensen wisselen elkaar erin af: elk heeft een tijd dienst, daarna neemt de volgende het over. Voeg een rooster toe aan de escalatieregels van een bereikbaarheidsbeleid, en het beleid roept op wie er dienst in heeft wanneer dat niveau wordt uitgevoerd.

> [!NOTE]
> Op OneUptime Cloud horen bereikbaarheidsroosters bij het abonnement **Growth** en hoger. Een rooster dat een project nog heeft, blijft de mensen erin oproepen, via de escalatieregels die het noemen, nadat een Growth-proefperiode afloopt of het abonnement omlaag gaat. Onder **Growth** toont de pagina **Bereikbaarheidsroosters** daarom de opmerking over het abonnement met de roosters die nog zijn ingesteld eronder, waar u ze kunt verwijderen. Een rooster maken of wijzigen vereist **Growth**.

:::cards
- [Wie elkaar afwisselen](#wie-elkaar-afwisselen): Maak een rooster met zijn eerste rotatie.
- [Lagen](#lagen): Stapel rotaties, beperk de diensturen en voeg een vangnet toe.
- [Als iemand afwezig is](#als-iemand-afwezig-is): Iemand in de rotatie overslaan tot die terug is.
- [Feestdagen](#feestdagen): Leg de feestdagen van uw team één keer vast en geef een laag op die dagen vrij.
- [Bereikbaarheidsuren](#bereikbaarheidsuren): Aangeven dat er in een rooster alleen tijdens de actieve uren van de lagen iemand bereikbaar hoeft te zijn.
- [API en Terraform](#roosters-maken-met-de-api-of-terraform): Maak roosters en hun rotaties als code.
:::

## Wie elkaar afwisselen

Wanneer u op de pagina **Bereikbaarheidsroosters** een rooster maakt, vraagt het formulier om de **Naam** en **Wie wisselen elkaar af?**. De mensen die u kiest, vormen de eerste laag van het rooster, **Layer 1**, de klok rond van dienst.

:::steps
1. Ga naar **Bereikbaarheid** > **Bereikbaarheidsroosters** en klik op **Bereikbaarheidsrooster maken**.
2. Vul een **Naam** in. Een naam die een ander rooster van het project al heeft, wordt geweigerd, ongeacht hoofdletters en spaties, zodat elke keuzelijst de roosters uit elkaar houdt.
3. Klik onder **Wie wisselen elkaar af?** op **Gebruiker toevoegen** en kies de mensen, in de volgorde waarin ze elkaar afwisselen.
4. Open desgewenst **Meer velden** om te wijzigen hoe lang elke beurt duurt, de tijdzone, de beschrijving of de labels.
5. Klik op **Bereikbaarheidsrooster maken**. Het nieuwe rooster opent daarna op de pagina **Lagen** ervan, waar u de rotatie kunt wijzigen of meer lagen kunt toevoegen.
:::

De mensen wisselen elkaar één voor één af, en de eerste heeft dienst zodra het rooster is gemaakt:

```mermaid title="Layer 1 met drie mensen en beurten van 1 week"
flowchart TB
    alice["Alice<br/>week 1"] -->|"overdracht"| bob["Bob<br/>week 2"]
    bob -->|"overdracht"| carol["Carol<br/>week 3"]
    carol -->|"terug naar de eerste"| alice
```

**Wie wisselen elkaar af?** is optioneel. Laat u het leeg, dan begint het rooster zonder lagen: het zet niemand van dienst totdat u op de pagina **Lagen** ervan een laag toevoegt. Die pagina opent met **Layer 1** klaar om in te vullen, en er wordt niets opgeslagen totdat u op **Wijzigingen opslaan** klikt. De vraag wordt alleen gesteld aan wie lagen mag toevoegen.

Al het andere staat onder **Meer velden**, ingeklapt tot u het opent:

| Veld | Wat het doet |
| --- | --- |
| **Elke beurt duurt** | **1 dag**, **1 week**, **2 weken** of **1 maand**, en **1 week** als u het niet wijzigt. Het wordt gevraagd zodra iemand elkaar afwisselt. Elke persoon heeft zo lang dienst, daarna neemt de volgende het over, op het tijdstip van de dag waarop het rooster is gemaakt. |
| **Tijdzone** | De tijdzone waarin overdrachtstijden en diensturen worden bijgehouden. Hij begint op de uwe. Wijzigt u hem later, dan blijft elke tijd staan zoals hij er staat: een overdracht om 09:00 blijft om 09:00, en een venster op maandag blijft op maandag. Elke tijdzone volgt de huidige regels van haar regio: America/Vancouver (Brits-Columbia) blijft vanaf 2026 het hele jaar op UTC-7. |
| **Beschrijving** | Notities over het rooster. |
| **Labels** | Labels om het rooster te vinden en te groeperen. |

Zolang iemand elkaar afwisselt en niets onder **Meer velden** is gewijzigd, zegt de ingeklapte kop wat er gebeurt: elke persoon heeft een week dienst, daarna neemt de volgende het over.

Ook iemand die voor het project is uitgenodigd maar er nog geen lid van is, kan meedraaien, maar niets roept diegene op tot de uitnodiging is geaccepteerd, en diegene krijgt niets te horen. Die beurt is een dekkingsgat, en de kanalen en de feed van elk bereikbaarheidsbeleid dat het rooster oproept zeggen dat, met de naam die met de uitnodiging is ingevuld, nooit met het e-mailadres: "⚠️ Nobody is paged for Payments through schedule Primary until tomorrow at 5:50 PM, when @bob takes over: Ivy is on call but hasn't joined the project yet." `/oneuptime oncall` in Slack en `oncall` in Microsoft Teams zeggen het ook. Zodra diegene lid wordt, komen oproepen aan, krijgt diegene te horen welk bereikbaarheidsbeleid hem nu oproept, en horen de kanalen "📞 Ivy has joined the project and is now on call for Payments until tomorrow at 5:50 PM, then @bob." Tot dan toont [Gereedheid en rapporten](/docs/on-call/readiness) diegene, met wat er moet gebeuren.

## Lagen

De rotatie van een rooster bestaat uit lagen, op de pagina **Lagen** ervan. Lagen worden van boven naar beneden gelezen: de hoogste laag met iemand van dienst is degene die oproept, dus zet de hoofdrotatie bovenaan en het vangnet eronder.

```mermaid title="De hoogste laag met iemand van dienst is degene die oproept"
flowchart TB
    start["Een niveau roept<br/>het rooster op"] --> first{"Iemand van dienst<br/>in de bovenste laag?"}
    first -->|"Ja"| pageTop["Die persoon<br/>oproepen"]
    first -->|"Nee"| next{"Iemand van dienst<br/>in de volgende laag?"}
    next -->|"Ja"| pageNext["Die persoon<br/>oproepen"]
    next -->|"Nee"| gap["Niemand wordt<br/>opgeroepen<br/>een dekkingsgat"]
```

**Laag toevoegen** voegt een laag toe die begint zoals de eerste: van dienst vanaf nu, elke persoon een week, de klok rond. Klap een laag uit om er mensen aan toe te voegen, en om te wijzigen wanneer hij begint, hoe vaak hij overdraagt, wanneer hij voor het eerst overdraagt en de uren waarop hij dienst heeft:

| Veld | Wat het instelt |
| --- | --- |
| **Laagnaam** | Wat de laag dekt, zoals "Primair op werkdagen". |
| **Ritme** | Hoe lang elke beurt duurt: **Dagelijks**, **Wekelijks** of **Aangepast**, in te stellen onder **Wissel elke**. |
| **Overdrachtsdag en -tijd** | Wanneer elke beurt naar de volgende persoon gaat: een dag en een tijd voor beurten die in weken tellen, anders alleen de **Overdrachtstijd**. |
| **Actieve uren** | De uren waarop de laag dienst heeft, in de tijdzone van het rooster: **24/7**, **Kantooruren (ma–vr, 9:00–17:00)**, **Werkavonden & weekenden**, **Alleen werkdagen** of **Aangepast**, voor **Specifieke tijdstippen van de dag** of **Specifieke tijdstippen van de week**. Daarbuiten nemen lagere lagen het over. |
| **Feestdagen** | Een feestdagenagenda op de feestdagen waarvan de laag vrij is, of **Geen: ook op feestdagen van dienst**. Zie [Feestdagen](#feestdagen). |
| **Ingangsdatum** | Onder **Meer velden**: wanneer de eerste persoon in de laag dienst krijgt. |

Een venster van **Specifieke tijdstippen van de week** loopt van de dag en tijd onder **Van:** tot de dag en tijd onder **Tot:**, en de dagen die het toont, zijn de dagen waarop het dienst heeft. Een venster waarvan de tijden op andere dagen vallen dan waarmee het is opgeslagen, zoals een venster dat via de API is geschreven met tijden die op andere dagen zijn gedateerd, of een venster dat is opgeslagen voordat de tijdzone van zijn rooster veranderde, is op zijn laag gemarkeerd met **Actieve uren te controleren** en zegt eronder als welke dagen het is opgeslagen. Het blijft dienst hebben op de getoonde dagen, en **Wijzigingen opslaan** houdt het daar: kies de dagen die u bedoelt voordat u opslaat.

Met actieve uren is elk venster een eigen dienst. Van 17:00 tot 07:00 is één dienst, die de volgende ochtend om 07:00 eindigt: in de **Tijdlijn van bereikbaarheidsroosters**, in de e-mails, in de mobiele app en in Slack en Microsoft Teams op dezelfde manier, in de tijdzone van het rooster en ook in de nachten waarin de klok verzet wordt. De beurt van iemand omvat al diens vensters tot de volgende overdracht, en diegene krijgt het één keer in elke richting te horen: "You are now on-call" wanneer het eerste venster van de beurt begint, met wanneer dat venster en wanneer de beurt eindigt, en "You are no longer on-call" wanneer het laatste venster eindigt, niet bij elk venster. Wilt u vóór elk venster een herinnering, kies dan een tijd bij **Herinner mij vóór diensten**, zoals [Agendafeeds](/docs/on-call/calendar-feeds#herinneringen-en-meldingen-over-hertoewijzing) beschrijft. Heeft iemand anders tussen twee vensters dienst, via een overschrijving of een lagere laag, of geeft een wijziging van de lagen het volgende venster aan iemand anders, dan is dat een overdracht en wordt het als zodanig gemeld. De diensttijd wordt nog steeds venster voor venster vastgelegd, en de kanalen en de feed van het bereikbaarheidsbeleid zeggen nog steeds telkens wie er dienst heeft.

Om te wijzigen welke laag eerst komt, gebruikt u de pijlen op de kaart van een laag: **Laag omhoog (hogere prioriteit)** of **Laag omlaag (lagere prioriteit)**.

Wijzigingen in wie elkaar afwisselt, wachten tot u ze opslaat, zodat u er meerdere kunt maken en controleren voordat iemands beurt verschuift. Sleep mensen in een nieuwe volgorde, voeg mensen toe of verwijder ze, zet een laag hoger of lager of verwijder er een, en de pagina toont elke wijziging voordat die is opgeslagen:

- Wie u hebt toegevoegd, is gemarkeerd met **Nieuw**, en wie u naar een nieuwe plek hebt gesleept met **Verplaatst**. De mensen die u hebt verwijderd, staan onder **Verwijderd bij opslaan**, elk met **Ongedaan maken**.
- Een laag die u verwijdert, meldt dat hij bij het opslaan wordt verwijderd, met **Ongedaan maken**.
- Elke laag en het uiteindelijke rooster tonen de rotatie zoals die wordt. Het uiteindelijke rooster is gemarkeerd met **Bevat niet-opgeslagen wijzigingen**.
- Een balk onderaan de pagina noemt de wijzigingen, met **Wijzigingen opslaan** en **Verwerpen**.

**Wijzigingen opslaan** slaat alle wijzigingen in één keer op. Wie er bereikbaar is, wordt daarna één keer bepaald, voor de lagen zoals ze zijn opgeslagen: wie bereikbaar wordt, dat niet meer is of de volgende is, hoort het één keer, niet één keer per wijziging. **Verwerpen** zet de lagen terug zoals ze het laatst zijn opgeslagen. Als u de pagina verlaat voordat u opslaat, wordt eerst gevraagd: **Wijzigingen opslaan** slaat op en verlaat de pagina dan, **Doorgaan met bewerken** blijft op de pagina, en **Wijzigingen verwerpen** verlaat de pagina zonder op te slaan.

Als iemand anders de lagen heeft gewijzigd nadat u de pagina opende, worden uw wijzigingen niet over die van hen heen opgeslagen. De balk meldt dat, en **Lagen opnieuw laden** toont de lagen zoals ze nu zijn, zodat u uw wijzigingen opnieuw kunt aanbrengen. Een laag die u met **Laag toevoegen** toevoegt, en een wijziging in de instellingen van een laag, wachten ook op **Wijzigingen opslaan**.

Elke persoon heeft een eigen kleur, zodat u hem of haar in één oogopslag kunt volgen: in elke laag, in het uiteindelijke rooster en de overrides ervan, en op de **Tijdlijn van bereikbaarheidsroosters**. In een rooster met maximaal acht personen hebben geen twee dezelfde kleur, en als u iemand toevoegt, verandert de kleur van de anderen nooit.

## Als iemand afwezig is

Gaat iemand op vakantie, sla die persoon dan over tot die terug is. Klap op de pagina **Lagen** van het rooster een laag open en klik naast de naam op **Overslaan tot…**. Dat opent het formulier voor afwezigheid met die persoon onder **Wie is afwezig?**, **Volgende persoon in de rotatie** onder **Wie vervangt?** en **Begint** op nu: zet **Eindigt** op het moment dat die terug is en sla het op. **Geldt voor** zegt waar die persoon wordt overgeslagen: het staat eerst op **Dit rooster**. Kies **Alle beleidsregels** voor iemand die helemaal afwezig is, of één beleid dat het rooster gebruikt. Heeft die persoon dan al afwezigheid, dan zegt het formulier dat naast de tijden terwijl u ze kiest, met **Die vervanging bewerken** om in plaats daarvan die andere te wijzigen.

Zolang die persoon afwezig is:

- Elke beurt van die persoon gaat naar de volgende persoon in de laag die niet afwezig is: in dit rooster, of met **Alle beleidsregels** in elk rooster waarin die zit. De beurten van anderen verschuiven niet, en die van de persoon zijn weer van hem of haar zodra die terug is.
- Als iedereen in een laag afwezig is, heeft de laag niemand met dienst en nemen de lagen eronder het over. De laag toont **Iedereen in deze laag is nu afwezig**.
- Met **Alle beleidsregels** slaan escalatieregels die de persoon rechtstreeks of via een team oproepen, die ook over. De uitvoering van het beleid vermeldt dat die afwezig is en tot wanneer.
- De rij van de persoon in de laag toont tot wanneer die afwezig is, en het uiteindelijke rooster en de **Tijdlijn van bereikbaarheidsroosters** tonen wie elk van de beurten heeft. In de agenda van het uiteindelijke rooster is elk van die beurten gemarkeerd met **⇄** en staan beide personen erbij: wie dienst heeft en wiens beurt het is.

Kiest u in plaats daarvan iemand onder **Wie vervangt?**, dan neemt die persoon, en niet de rotatie, in dit rooster de beurten van de afwezige persoon over. Met **Alle beleidsregels** krijgt die alle oproepen van de afwezige persoon, uit elk rooster en elk beleid.

Afwezigheid die zo is toegevoegd, staat op de pagina **Overschrijvingen** van het rooster, met elke andere override die verandert wie hier dienst heeft, en met wat elke override nog meer verandert, en bij de gebruikersoverschrijvingen van het rooster op zijn pagina **Lagen**. Op beide haalt **Nu beëindigen** de persoon eerder terug. Is de rol van uw team beperkt tot wat het bezit of tot enkele labels, dan biedt **Geldt voor** alleen aan waarvoor u overrides mag toevoegen; zijn dat meerdere beleidsregels en niet het rooster, dan vinkt u die aan onder **Bereikbaarheidsbeleid**, met één override per beleid. **Overslaan tot…** is alleen vergrendeld waar u dat voor geen daarvan mag, en zegt dan waarom. Zie [Gebruikersoverschrijvingen](/docs/on-call/user-overrides).

Via de API slaat een gebruikersoverride (`/api/on-call-duty-policy-user-override`) die zonder `routeAlertsToUserId` wordt gemaakt, de persoon in `overrideUserId` over van `startsAt` tot `endsAt`, in het rooster van `onCallDutyPolicyScheduleId`, of overal als er geen rooster is opgegeven.

Het **Overzicht** van een rooster heeft een kaart **Gebruikt door**: de bereikbaarheidsbeleidsregels waarvan de escalatieregels oproepen wie er bereikbaar is, met de regels die dat doen. Doet geen enkel dat, dan zegt de kaart het en linkt naar het bereikbaarheidsbeleid. Het rooster verwijderen, op zijn pagina of vanuit de lijst, zegt eerst welk beleid via het rooster oproept. Beleid dat u niet mag openen, wordt geteld maar niet genoemd. Een rooster met dezelfde naam als een ander rooster, uit de tijd dat namen nog niet hoefden te verschillen, is in de lijst **Bereikbaarheidsroosters** gemarkeerd met **Zelfde naam als een ander rooster**, en die lijst zegt hoeveel het er zijn: vergelijk hun lagen en hernoem er dan één met **Hernoemen** in de rij ervan.

## Feestdagen

Feestdagen worden één keer bijgehouden, in een feestdagenagenda, in plaats van als override voor elke persoon op elke feestdag:

:::steps
1. Ga naar **Bereikbaarheid** > **Feestdagenagenda's** en klik op **Feestdagenagenda aanmaken**. Vul een **Naam** in, zoals "Denemarken".
2. Klik op de pagina van de agenda voor elke feestdag op **Feestdag toevoegen**, met de **Naam** en **Eerste dag** ervan, en bij een feestdag van meer dan één dag ook **Laatste dag**.
3. Klap op de pagina **Lagen** van een rooster een laag uit, kies de agenda onder **Feestdagen** en klik op **Wijzigingen opslaan**.
:::

In plaats van de feestdagen in te voeren, kan een agenda een openbare feestdagenagenda volgen: klik op de pagina ervan onder **Agendalink** op **Link toevoegen** en plak de iCal-link (.ics) van die agenda. OneUptime leest hem meteen en daarna elke dag, en neemt de gebeurtenissen van een hele dag over als feestdagen, zodat die van volgend jaar er al staan zonder dat iemand ze invoert. De link wordt versleuteld opgeslagen en nooit meer getoond: de kaart toont de site waarvan hij wordt gelezen, wanneer hij voor het laatst is gelezen en wat er misging als een leesactie mislukte.

Een agenda wordt door het hele project gedeeld: de roosters van elk team kunnen hem volgen. Daarom vraagt het maken, bewerken of verwijderen van een agenda, of van een feestdag erin, een machtiging voor bereikbaarheidsroosters [met een bereik over alle resources in het project](/docs/permissions/index#bereik-hoe-ver-een-toegestane-machtiging-reikt). Is uw rol beperkt tot wat u bezit of tot enkele labels, dan zijn de knoppen vergrendeld en zeggen ze waarom; u ziet nog steeds elke agenda en kunt er een kiezen voor een laag van uw eigen roosters.

Op elke feestdag heeft niemand in de laag dienst, van het begin van de dag tot het einde ervan op de klok van het rooster:

- De lagen eronder nemen het over, zoals ze dat buiten de actieve uren van de laag doen. Zonder laag eronder wordt niemand opgeroepen.
- De beurten gaan gewoon door: een feestdag verschuift niemands beurt.
- Wie later bij de laag komt, is meteen vrij op de feestdagen, zonder dat er iets voor diegene hoeft te worden toegevoegd.
- De kaart van de laag noemt de agenda, en de laag, het uiteindelijke rooster, de **Tijdlijn van bereikbaarheidsroosters** en de agendafeeds laten de feestdagen weg.

Een voorbeeld: een laag die van maandag tot en met vrijdag van 08:00 tot 16:00 in Europe/Copenhagen dienst heeft en vrij is op de feestdagen van een agenda met 25 december erin, heeft op vrijdag 25 december 2026 niemand van dienst en heeft vanaf 08:00 op maandag 28 december weer dienst. Een bereikbaarheidsregel die alleen tijdens werktijden oproept, kan dezelfde feestdagen weglaten: zie [Waarschuwingsregels en instellingen](/docs/alerts/settings) en [Incidentinstellingen en automatisering](/docs/incidents/settings). Dat kunnen ook de [servicetijden](/docs/slo/introduction#servicetijden) van een SLO of een statuspagina.

## Bereikbaarheidsuren

Een rooster dekt de klok rond, tenzij anders aangegeven: elk moment waarop niemand erin dienst heeft, is een dekkingsgat. Voor een team dat alleen tijdens kantooruren dienst heeft, met lagen die van maandag tot en met vrijdag van 08:00 tot 16:00 actief zijn, is zo elke avond en elk weekend een gat.

Om alleen tijdens de actieve uren van de lagen iemand bereikbaar te hebben, opent u het **Overzicht** van het rooster en zet u **Alleen tijdens de actieve uren van de lagen** aan op de kaart **Bereikbaarheidsuren**. De instelling wordt opgeslagen zodra u ze omzet, en staat voor elk rooster uit tot u ze aanzet. De bereikbaarheidsuren van het rooster zijn dan de uren waarin ten minste één van de lagen actief is: de **Actieve uren** van elke laag, vanaf de start van de laag, zonder haar **Feestdagen**. Daarbuiten is het buiten diensttijd, en hoeft er niemand bereikbaar te zijn:

- Het uiteindelijke rooster toont **Buiten diensttijd** en tot wanneer, in plaats van een gat, en telt alleen de bereikbaarheidsuren als het zegt hoeveel er gedekt is.
- De **Tijdlijn van bereikbaarheidsroosters** tekent buiten de bereikbaarheidsuren geen gat, en toont **Buiten diensttijd** onder de naam van het rooster.
- De lijst **Bereikbaarheidsroosters** en het bereikbaarheidsbeleid dat via het rooster oproept, tonen ook **Buiten diensttijd**, en de inrichtingsstatus telt het niet als een rooster waarin niemand bereikbaar is.
- Een gat binnen de bereikbaarheidsuren blijft een gat, en wordt gemeld zoals voorheen.

Geen oproep gaat verloren door buiten diensttijd. Als een oproep alle escalatieregels doorloopt en niemand bereikt terwijl een rooster dat de regels oproepen buiten diensttijd is, wacht de uitvoering als **Wachten**, zegt ze wanneer het oproepen begint en roept ze opnieuw op vanaf de eerste escalatieregel zodra de bereikbaarheidsuren van het rooster beginnen. Wordt het incident of de waarschuwing eerst bevestigd of opgelost, dan eindigt de uitvoering zonder oproep. Een testoproep wacht niet: die toont wat een oproep nu zou doen.

Bereikbaarheidsuren die niet binnen 62 dagen opnieuw beginnen, zijn geen buiten diensttijd: is er dan niemand bereikbaar, dan is dat een gat. Zolang een rooster de klok rond dekt, zeggen het uiteindelijke rooster en de pagina **Lagen** wanneer de gaten buiten de actieve uren van de lagen vallen, met een link naar de schakelaar.

## Roosters maken met de API of Terraform

Bereikbaarheidsroosters zijn de resource `/api/on-call-duty-policy-schedule`; hun lagen en de mensen daarin zijn de resources `/api/on-call-duty-schedule-layer` en `/api/on-call-duty-schedule-layer-user`.

- Een rooster maken met `firstLayerUsers` (een lijst met gebruikers-id's, in de volgorde waarin ze elkaar afwisselen) in de `miscDataProps` geeft het zijn eerste laag, net als in het dashboard: **Layer 1**, van dienst vanaf nu, de klok rond. `firstLayerRotation` zegt hoe lang elke beurt duurt, als een rotatie zoals `{"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 1}}`; zonder deze waarde een week. Elke gebruiker moet lid van het project zijn en de aanroeper moet lagen mogen maken; anders wordt het rooster niet gemaakt.
- Een rooster dat zonder deze waarden wordt gemaakt, heeft zoals voorheen geen lagen; de Terraform-resource voor roosters stuurt ze niet mee.
- Een laag die zonder `rotation` wordt gemaakt, draagt elke week over, en een laag zonder `restrictionTimes` heeft de klok rond dienst, zoals een nieuwe laag in het dashboard begint.
- Feestdagenagenda's zijn de resource `/api/holiday-calendar`, en hun feestdagen de resource `/api/holiday`: de `startsOn` en `endsOn` van een feestdag zijn datums zoals `2026-12-25`, en de `calendarUrl` van een agenda, de iCal-link ervan, kan worden geschreven maar wordt nooit teruggelezen. De `holidayCalendarId` van een laag is de agenda op de feestdagen waarvan de laag vrij is; `null` geeft de laag ook op feestdagen weer dienst.
- De `coversOnlyActiveHours` van een rooster, `false` tenzij ingesteld, is `true` als er alleen tijdens de actieve uren van de lagen iemand bereikbaar hoeft te zijn. `rosterOffHoursUntil` is alleen-lezen: zolang het rooster buiten diensttijd is, geeft het aan wanneer de bereikbaarheidsuren beginnen.
- De `restrictionTimes` van een laag, haar actieve uren, noemen het type onder `restrictionType`: `None` (de klok rond dienst), `Daily` of `Weekly`. `restictionType`, de oudere spelling zonder de tweede "r", wordt ook gelezen, en elk antwoord bevat het type onder beide, zodat een client of een Terraform-configuratie die met een van beide is geschreven blijft werken; de laag wordt opgeslagen met `restrictionType`. `restictionType` in antwoorden is verouderd: antwoorden bevatten het tot de eerste hoofdversie die op of na 1 juni 2027 uitkomt, en schrijfacties zullen het altijd lezen. Schrijf `restrictionType`.
- Een `Weekly`-venster, `{"startDay", "startTime", "endDay", "endTime"}`, heeft dienst op de dagen die het noemt: zijn `startTime` en `endTime` moeten in de tijdzone van het rooster op zijn `startDay` en `endDay` vallen. Een venster waarvan de tijd op een andere dag valt, wordt geweigerd met een `400` die het venster noemt, de dag waarop de tijd valt en een tijd op de genoemde dag om in plaats daarvan te sturen. Een weggelaten dag is de dag waarop de tijd valt. Een venster dat precies wordt teruggestuurd zoals de laag het bevat, wordt niet opnieuw beoordeeld, zodat een client die een laag leest en terugschrijft daarom niet wordt geweigerd. In een rooster zonder tijdzone, waarvan de tijden in UTC worden gelezen, wordt een tijd alleen geweigerd als hij in geen enkele tijdzone op zijn dag valt.
- Bij een upgrade van OneUptime wordt elk opgeslagen venster waarvan de tijden op andere dagen vallen dan het noemt, en in geen enkele tijdzone op die dagen, op hetzelfde tijdstip van de dag naar de dagen verplaatst die het noemt, en wordt opnieuw bepaald wie er dienst heeft. Een venster waarvan de tijden in een andere tijdzone op zijn dagen vallen, wat kan gebeuren bij een venster dat in een andere zone is ingesteld of is opgeslagen voordat de tijdzone van zijn rooster veranderde, blijft zoals het is, zodat het oproept zoals voorheen, en wordt gemarkeerd met **Actieve uren te controleren**.
- Wordt de `timezone` van een rooster van de ene zone naar een andere gewijzigd, dan gaan `startsAt`, `handOffTime` en `restrictionTimes` van zijn lagen mee naar de klok van de nieuwe zone: elk toont daar dezelfde datum, dag en tijd van de dag als voorheen. Krijgt een rooster zijn eerste tijdzone, of wordt die weggehaald, dan blijven de momenten zoals ze zijn.
- Een schrijfactie waardoor een laag op geen enkel moment dienst zou hebben, wordt geweigerd met een `400` die de sleutel noemt: een type dat ontbreekt, onbekend is of onder de twee spellingen verschilt (een update neemt het type dat afwijkt van het huidige type van de laag); een `Daily`-venster waarvan `startTime` en `endTime` geen datums en tijden zijn (alleen `"09:00"` wordt geweigerd); een `Weekly`-beperking zonder `weeklyRestrictionTimes`; of een venster dat op hetzelfde tijdstip opent en sluit. Een `rotation` waarvan de `intervalType` niet `Hour`, `Day`, `Week`, `Month` of `Year` is, wordt op dezelfde manier geweigerd.
- Een laag die werd opgeslagen voordat deze schrijfacties werden geweigerd, zonder een type dat werd gelezen, had nooit dienst. Bij een upgrade van OneUptime wordt elke zulke laag gelezen volgens de uren die ze bevat, zo opgeslagen en wordt opnieuw bepaald wie er dienst heeft in haar rooster, zodat haar mensen vanaf dan worden opgeroepen en dat te horen krijgen.
- Een wijziging van de lagen van een rooster en de mensen daarin, gemaakt met de API of Terraform, wordt als één wijziging gemeld: wie er bereikbaar is, wordt bepaald zodra de lagen een halve minuut niet zijn gewijzigd, en wie bereikbaar wordt, dat niet meer is of de volgende is, hoort het één keer, niet één keer per geschreven laag of persoon. Oproepen gaan naar wie de lagen bereikbaar maken zodra elke wijziging is opgeslagen.
- Om in één keer te wijzigen wie er beurten heeft in de lagen van een rooster, zoals **Wijzigingen opslaan** op de pagina **Lagen** doet, leest u de lagen met `GET /api/on-call-duty-policy-schedule/<schedule-id>/layers` en stuurt u ze gewijzigd terug naar `POST /api/on-call-duty-policy-schedule/<schedule-id>/save-layers`. Ze noemen elke laag die het rooster houdt, de hoogste prioriteit eerst, elk met haar mensen in de volgorde van hun beurten: wie al in een laag zit met zijn `layerUserId`, wie erbij komt alleen met `userId`. `deletedLayerIds` noemt de lagen die worden verwijderd.
- Een opslag wordt helemaal of helemaal niet geschreven, en wie er bereikbaar is, wordt één keer bepaald, meteen. Een opslag die wordt gedaan nadat iemand anders de lagen heeft gewijzigd, wordt geweigerd met 409, omdat de `basedOnVersion` ervan niet meer die van de lagen is: lees de lagen opnieuw en maak de wijziging op wat er nu staat. De Terraform-resource `oneuptime_on_call_schedule_layers` slaat de lagen van een rooster zo op.

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-policy-schedule \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "projectId": "<project-id>",
      "name": "Primary on-call",
      "timezone": "Europe/Berlin"
    },
    "miscDataProps": {
      "firstLayerUsers": ["<user-id-1>", "<user-id-2>", "<user-id-3>"],
      "firstLayerRotation": {"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 1}}
    }
  }'
```

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-schedule-layer \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "name": "Nights",
      "onCallDutyPolicyScheduleId": "<schedule-id>",
      "startsAt": "2026-11-23T08:00:00.000Z",
      "handOffTime": "2026-11-30T08:00:00.000Z",
      "rotation": {"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": {"_type": "PositiveNumber", "value": 1}}},
      "restrictionTimes": {"_type": "RestrictionTimes", "value": {
        "restrictionType": "Daily",
        "dayRestrictionTimes": {
          "startTime": {"_type": "DateTime", "value": "2026-01-05T17:00:00+01:00"},
          "endTime": {"_type": "DateTime", "value": "2026-01-05T07:00:00+01:00"}
        }
      }}
    }
  }'
```

```bash
curl -X PUT https://oneuptime.com/api/on-call-duty-schedule-layer/<layer-id> \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "restrictionTimes": {"_type": "RestrictionTimes", "value": {
        "restrictionType": "Weekly",
        "weeklyRestrictionTimes": [{
          "startDay": "Monday",
          "startTime": {"_type": "DateTime", "value": "2026-01-05T09:00:00+01:00"},
          "endDay": "Friday",
          "endTime": {"_type": "DateTime", "value": "2026-01-09T17:00:00+01:00"}
        }]
      }}
    }
  }'
```

```bash
curl https://oneuptime.com/api/on-call-duty-policy-schedule/<schedule-id>/layers \
  -H "apikey: $ONEUPTIME_API_KEY"

curl -X POST https://oneuptime.com/api/on-call-duty-policy-schedule/<schedule-id>/save-layers \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "basedOnVersion": "<the version the read answered>",
    "layers": [
      {
        "layerId": "<layer-id>",
        "users": [
          {"layerUserId": "<row-of-user-2>", "userId": "<user-id-2>"},
          {"layerUserId": "<row-of-user-1>", "userId": "<user-id-1>"},
          {"userId": "<user-id-4>"}
        ]
      }
    ],
    "deletedLayerIds": []
  }'
```

## Volgende stappen

:::cards
- [Escalatieregels](/docs/on-call/escalation-rules): Laat een niveau van een bereikbaarheidsbeleid dit rooster oproepen.
- [Tijdlijn van bereikbaarheidsroosters](/docs/on-call/schedule-timeline): Bekijk alle roosters naast elkaar, met de dekkingsgaten.
- [Agendafeeds](/docs/on-call/calendar-feeds): Zet diensten in Google Agenda, Outlook of Apple Agenda.
- [Hoe ik bereikbaar ben](/docs/notifications/on-call-rules): Bepaal hoe een oproep u bereikt terwijl u bereikbaarheidsdienst hebt.
:::
