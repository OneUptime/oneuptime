# Undantagsövervakning

En undantagsmonitor räknar inom ett tidsfönster de undantag som dina tjänster rapporterar till OneUptime och som matchar dina filter (meddelande, undantagstyp, miljö, tjänst). När antalet uppfyller dina kriterier ändrar den monitorns status, skapar ett larm eller deklarerar en incident. Använd den för att varnas om varje ny krasch i produktion, om en enda undantagstyp eller om en plötslig ökning av fel.

:::cards
- [Skapa monitorn](#skapa-en-undantagsmonitor): Välj vilka undantag som räknas och när du ska varnas.
- [Miljöer](#miljöer): Begränsa monitorn till `production`.
- [Så utvärderas den](#så-utvärderas-den): Vad som räknas, och vad det gör att lösa ett undantag.
- [Kriterier](#kriterier): Villkoren och standardvärdena.
:::

## Så fungerar det

```mermaid title="Varje minut räknar och kontrollerar en undantagsmonitor"
flowchart TB
    App["Dina tjänster"] -->|OpenTelemetry| Store[("Undantag i OneUptime")]
    Store --> Skip["Utelämna lösta och<br/>arkiverade undantag"]
    Skip --> Count["Räkna matchande undantag<br/>i tidsfönstret"]
    Count --> Check{"Kriterier uppfyllda?"}
    Check -->|"Första träff"| Act["Ändra status,<br/>larm eller incident"]
    Check -->|Inget| Default["Standardstatus"]
```

Varje minut räknar OneUptime de undantag som matchar monitorns filter och inträffade inom dess tidsfönster, och utelämnar undantag som du har markerat som lösta eller arkiverat. Antalet jämförs med monitorns kriterier uppifrån och ned, och det första kriteriet som matchar avgör vad som händer. När inget matchar går monitorn tillbaka till sin standardstatus.

## Innan du börjar

- Dina tjänster skickar undantag till OneUptime via OpenTelemetry. Se [OpenTelemetry](/docs/telemetry/open-telemetry).
- För att begränsa en monitor till en miljö måste dina tjänster ange resursattributet `deployment.environment`.

## Skapa en undantagsmonitor

:::steps
### Börja en ny monitor

Gå till **Monitorer** och klicka på **Skapa monitor**. Eller klicka på **Skapa monitor** bredvid **Lös** på ett undantags sida: den nya monitorn bevakar från början det undantagets typ i dess tjänst och larmar när det händer igen.

### Välj Exceptions

Under **Monitortyp** klickar du på **Fler monitortyper** och väljer **Undantag** under **Telemetri**, eller skriver `exceptions` i sökrutan. Ange ett **Namn** och klicka sedan på **Nästa**.

### Välj vad monitorn ska berätta om

Under **Vad ska den här övervakningen berätta om?** väljer du **Alla undantag** eller **För många undantag**. Varje val fyller i regeln, som du kan ändra längre ned. Välj **Något annat** för att ställa in den själv. **Ett nytt undantag**, **Ett löst undantag kommer tillbaka** och **Undantagen toppar** larmar vid ett undantag som ses för första gången, vid ett som kom tillbaka efter att du löste det, och vid en ökning långt över vad som är normalt för den timmen i veckan.

### Välj vilka undantag som ska räknas

I **Undantag att bevaka** anger du **Meddelandet innehåller**, **Undantagstyper** och **Miljöer**. Ett filter som du lämnar tomt matchar alla undantag. **Matchande undantag** under filtren visar de undantag som de matchar just nu.

### Begränsa dem (valfritt)

Öppna **Fler fält** för att filtrera efter telemetritjänst eller infrastrukturentitet, för att bara räkna ohanterade undantag eller utelämna vissa typer, eller för att även räkna lösta och arkiverade undantag.

### Säg när det ska larmas

I **När det ska larmas** väljer du ett **Villkor**, **Antal undantag** och ett **Tidsfönster**. Meningen under dem upprepar regeln med vanliga ord. Diagrammet under den räknar de matchande undantagen i varje fönster under de senaste timmarna, ritar regelns tal som en linje och berättar hur ofta regeln skulle ha larmat. Dess knapp föreslår ett tal som regeln inte skulle ha passerat under den tiden. **Larma vid** väljer vad regeln jämför: **Undantag**, **Nya undantag**, **Undantag som kom tillbaka** eller **En ökning över det vanliga**. Diagrammet ritas bara för **Undantag**. Med **Ovanligt hög**, som **Undantagen toppar** ställer in, finns det inget tal att ange: Välj en **Känslighet** i stället.

### Välj vad som händer

I **Vad som händer** väljer du **Skapa ett larm**, **Deklarera en incident** eller **Båda**, och ger det en titel och en allvarlighetsgrad. Medan regeln matchar visar monitorn statusen under **Fler fält**; när den slutar matcha går monitorn tillbaka till sin standardstatus, och larmet eller incidenten löser sig själv.

### Skapa monitorn

Klicka på **Skapa monitor**. Monitorn öppnas på sin sida **Översikt**, och dess första utvärdering körs inom en minut.
:::

## Vad den frågar efter

| Fält | Vad det matchar | Standard |
| --- | --- | --- |
| **Meddelandet innehåller** | Undantag vars meddelande innehåller denna text, utan skillnad på versaler och gemener. | Tomt: alla undantag |
| **Undantagstyper** | Undantag av någon av dessa typer, separerade med kommatecken, som `TypeError, NullReferenceException`. Typnamnet måste matcha exakt. | Tomt: alla typer |
| **Miljöer** | Undantag från någon av dessa miljöer, separerade med kommatecken (se [Miljöer](#miljöer)). | Tomt: alla miljöer |
| **Tidsfönster** (i **När det ska larmas**) | Undantag från de senaste 5 sekunderna upp till de senaste 24 timmarna. | **Senaste 5 minuterna** |
| **Filtrera efter tjänst** (under **Fler fält**) | Undantag från någon av de valda tjänsterna. | Tomt: alla tjänster |
| **Filtrera efter infrastrukturenhet** (under **Fler fält**) | Undantag från någon av de valda värdarna, poddarna, containrarna och andra entiteterna. | Tomt: alla entiteter |
| **Endast ohanterade undantag** (under **Fler fält**) | Bara de undantag som inget fångade, till exempel en krasch: de som undantagsutforskaren markerar som **Ohanterad**. Ett undantag som inte anger om det fångades räknas som hanterat. | Av |
| **Utelämna undantagstyper** (under **Fler fält**) | Inte undantagen av dessa typer, separerade med kommatecken, som `ANR, Hang`. Typnamnet måste matcha exakt. En typ som anges här utelämnas även när **Undantagstyper** också anger den. | Tomt: ingen typ utelämnas |
| **Inkludera lösta undantag** (under **Fler fält**) | Räkna även undantag som är markerade som lösta. | Av |
| **Inkludera arkiverade undantag** (under **Fler fält**) | Räkna även arkiverade undantag. | Av |

Alla filter som du anger måste matcha för att ett undantag ska räknas.

### Miljöer

Miljöer kommer från OpenTelemetry-resursattributet `deployment.environment` på varje undantag, samma värde som undantagsutforskaren filtrerar på med `env:production`. Ange en miljö, eller flera separerade med kommatecken; ett undantag räknas när dess miljö matchar någon av dem.

Jämförelsen är exakt och skiljer på versaler och gemener: `production` matchar inte `Production` eller `prod`. Undantag utan miljö räknas inte när det här filtret är angivet. Lämna det tomt för att räkna undantag från alla miljöer, även de utan miljö.

Miljöfiltret kombineras med alla andra filter, så en monitor som är begränsad till en telemetritjänst och `production` räknar bara den tjänstens produktionsundantag.

När du skapar monitorn via API:et anger du `environments` på stegets `exceptionMonitor` som en lista med miljönamn:

```json
{
  "exceptionMonitor": {
    "telemetryServiceIds": [],
    "environments": ["production"],
    "exceptionTypes": [],
    "message": "",
    "includeResolved": false,
    "includeArchived": false,
    "lastXSecondsOfExceptions": 300
  }
}
```

Via API:et är **Endast ohanterade undantag** `unhandledOnly` och **Utelämna undantagstyper** `excludedExceptionTypes`, en lista med typnamn. En mobilapps rekommendation **App Crashes** sätter båda, så att den räknar appens krascher och inte när appen fryser:

```json
{
  "exceptionMonitor": {
    "unhandledOnly": true,
    "excludedExceptionTypes": ["ANR", "Hang"]
  }
}
```

## Så utvärderas den

- **Varje minut.** En undantagsmonitor kontrolleras inte av sonder, så den har inget intervall att ange och ingen sida **Sonder och intervall**.
- **Förekomster, inte undantagstyper.** Monitorn räknar varje gång ett matchande undantag inträffade inom **Tidsfönster**. Ett undantag som kastas 40 gånger räknas som 40.
- **En mobilapps krasch räknas när den kommer in.** En app som kraschar skickar kraschen nästa gång den öppnas, ofta timmar senare, med tiden då den inträffade. Därför räknas appens krascher, ANR:er och hängningar i det fönster de kommer in i, var och en en gång, även för **Nya undantag** och andelarna av sessionerna och installationerna, och larmet säger när de inträffade. Det som kommer in mer än en dag efter att det inträffade räknas inte, så en låda med gamla enheter som slås på larmar ingen. Detsamma gäller krascher som [Sentrys SDK:er](/docs/telemetry/compatible-endpoints#sentry-sdker) rapporterar.
- **Lösta och arkiverade undantag utelämnas.** Om du inte aktiverar **Inkludera lösta undantag** eller **Inkludera arkiverade undantag** räknas inte förekomsterna av ett undantag som du har markerat som löst eller arkiverat. Att markera ett undantag som löst kan därför stänga den incident som det öppnade. När ett löst undantag inträffar igen blir det automatiskt olöst och räknas igen.
- **Inga undantag är ett antal på 0.**
- **OneUptimes eget avbrott är inte tystnad.** Så länge tidsfönstret innehåller tid då OneUptime självt inte tog emot data (det startade om, uppgraderades eller arbetade ikapp en eftersläpning) väntar kontrollen: statusen ändras inte, och ingen incident eller larm öppnas eller löses. Se [När OneUptime inte tar emot data](/docs/monitor/when-oneuptime-is-not-receiving).
- **Kriterier uppifrån och ned.** Det första kriteriet som matchar avgör, så lägg det allvarligaste överst.

Varje statusändring registreras med sin orsak på monitorns **Statustidslinje**.

## Kriterier

En undantagsmonitors kriterier har åtta sorters **Filtertyp**: **Antal undantag**, antalet undantag som matchade i fönstret, samt **Nya undantag**, **Undantag med regression**, **Ökning av undantag (i %)**, **Sessioner med undantag (i %)**, **Sessioner**, **Installationer med undantag (i %)** och **Installationer**, som beskrivs nedan. **När det ska larmas** ställer in ett kriterium, vars **Villkor** är **Fler än**, **Minst**, **Färre än**, **Högst**, **Exakt**, **Ovanligt hög**, **Ovanligt låg** eller **Ovanligt hög eller låg**. För flera kriterier, eller ett med mer än ett filter, klickar du på **Redigera som egna kriterier** under **Fler fält** i **Vad som händer**: varje kriterium där har ett **Filtervillkor** och ett **Värde**.

| Filtervillkor | Matchar när antalet undantag är… |
| --- | --- |
| **Större än** | över värdet |
| **Större än eller lika med** | lika med värdet eller högre |
| **Mindre än** | under värdet |
| **Mindre än eller lika med** | lika med värdet eller lägre |
| **Lika med** | exakt värdet |
| **Inte lika med** | allt utom värdet |
| **Onormalt hög** | över det förväntade intervallet för den här timmen i veckan |
| **Onormalt låg** | under det intervallet |
| **Avvikande** | utanför det intervallet, åt vilket håll som helst |

Avvikelsevillkoren har inget **Värde**. Välj en **Känslighet** (Låg, Medel, som är standard, eller Hög) och, i de egna kriterierna, ett **Baslinjefönster** på 14 (standard), 28, 60 eller 90 dagar. Bara **Antal undantag** har dem: se [Toppar jämfört med det normala](#toppar-jämfört-med-det-normala).

En undantagsmonitor som skapats i Skapa monitor börjar med regeln för det du valde under **Vad ska den här övervakningen berätta om?**:

| Val | Regel | Vad som händer |
| --- | --- | --- |
| **Alla undantag** | **Fler än** `0` under **Senaste 5 minuterna** | Skapar ett larm, som löser sig själv |
| **För många undantag** | **Fler än** `20` under **Senaste 5 minuterna** | Skapar ett larm, som löser sig själv |
| **Ett nytt undantag** | **Nya undantag**: **Fler än** `0` under **Senaste 10 minuterna** | Skapar ett larm, som löser sig själv |
| **Ett löst undantag kommer tillbaka** | **Undantag som kom tillbaka**: **Fler än** `0` under **Senaste 10 minuterna** | Skapar ett larm, som löser sig själv |
| **Undantagen toppar** | **Ovanligt hög** under **Senaste 15 minuterna** | Skapar ett larm, som löser sig själv |

En undantagsmonitor som skapats via API:et eller Terraform har bara de kriterier du ger den. Utan kriterier bedöms den aldrig och stannar i den status den började i. De här två är en början:

| Kriterium | Filter | Effekt |
| --- | --- | --- |
| Kontrollera om … har undantag | **Antal undantag** **Större än** `0` | Markerar monitorn som offline och deklarerar en incident, som löses automatiskt |
| Kontrollera om … inte har några undantag | **Antal undantag** **Lika med** `0` | Markerar monitorn som online |

## Nya, återkomna och stigande undantag

Utöver hur många undantag som inträffade kan en undantagsmonitor larma om det en felspårare börjar med. Vart och ett läses bara när ett kriterium kontrollerar det.

| Filtertyp | Vad den räknar i fönstret |
| --- | --- |
| **Nya undantag** | Matchande undantag som ses för första gången och varken är lösta eller arkiverade. |
| **Undantag med regression** | Matchande undantag som du har löst, som kom tillbaka och fortfarande är öppna. |
| **Ökning av undantag (i %)** | Hur långt antalet matchande undantag ligger över det vanliga: dagen före fönstret, per fönster av samma längd, minst ett. Tio undantag efter en lugn dag ger 900 %. |

Nya och återkomna undantag filtreras på tjänst, undantagstyp, miljö och meddelande, och även på infrastrukturentitet: ett undantag räknas när en av dess förekomster i fönstret kom från en av de valda entiteterna.

## En andel av sessionerna

En app på tusentals telefoner har alltid några krascher, så det teamet vill få veta är när andelen ökar. För en app vars spans har `session.id`, till exempel en mobilapp, kan en undantagsmonitor larma om andelen sessioner där ett undantag inträffade. Båda filtertyperna läses bara när ett kriterium kontrollerar dem.

| Filtertyp | Vad den läser i fönstret |
| --- | --- |
| **Sessioner med undantag (i %)** | Andelen av fönstrets sessioner där ett matchande undantag inträffade. Utan sessioner i fönstret finns ingen andel, och inget kriterium på den matchar. |
| **Sessioner** | Fönstrets sessioner: de distinkta `session.id` i spans från monitorns tjänster. Kombinera den med andelen, så att en andel av några få sessioner inte larmar. |

Med **Endast ohanterade undantag** påslaget och typerna `ANR` och `Hang` utelämnade är andelen en mobilapps kraschfrekvens. En mobilapps rekommendation **App Crash Rate** larmar när mer än 1,09 % av en timmes sessioner kraschar, den nivå som Android vitals kallar dåligt beteende, så snart timmen har minst 250 sessioner. **App ANR Rate** räknar bara `ANR` och `Hang`, över 0,47 %. För att skriva en sådan regel själv väljer du **En andel av sessionerna** under **Larma vid** i **När det ska larmas**.

## En andel av installationerna

Över ett dygn är den nivå som Android vitals bedömer och Play Console visar andelen av en apps installationer som kraschade: någon vars app kraschar fem gånger är en installation som kraschade. För en mobilapp vars telemetri anger sin installation kan en undantagsmonitor larma om den andelen, bredvid eller i stället för andelen sessioner.

| Filtertyp | Vad den läser i fönstret |
| --- | --- |
| **Installationer med undantag (i %)** | Andelen av fönstrets installationer där ett matchande undantag inträffade. Utan installationer i fönstret finns ingen andel, och inget kriterium på den matchar. |
| **Installationer** | Fönstrets installationer: de distinkta installationer som spans från monitorns tjänster anger. Kombinera den med andelen, så att en andel av några få installationer inte larmar. |

En installation är det som appens resurs anger: det `app.installation.id` som OpenTelemetry Android 1.1 och senare sätter, annars en iOS-apps `device.id`, dess leverantörs-id. En Android-installation upphör när appen avinstalleras, så en ominstallation är en ny installation. En iOS-installation varar så länge någon av leverantörens appar finns kvar på enheten, så att installera om den enda ger en ny installation, men att installera om en av två gör det inte. En installation hör till fönstret när dess app skickade en span i det. En krasch räknas ändå när dess installation inte skickade någon, som en iOS-krasch som MetricKit rapporterar en dag senare, och andelen blir aldrig över 100 %.

**Daily Crash Rate** larmar när mer än 1,09 % av minst 250 installationer kraschar under ett dygn, och **Daily ANR Rate** när mer än 0,47 % av dem får en ANR eller ett häng. För att skriva en sådan regel själv väljer du **En andel av installationerna** under **Larma vid** i **När det ska larmas**.

## Toppar jämfört med det normala

**Undantagen toppar** jämför fönstret med samma timmar under veckorna innan, inte med ett fast tal. En topp på måndagsmorgonen är normal en måndagsmorgon, samma antal klockan 3 en söndag är det inte, och en långsam ökning över flera dagar syns så snart den lämnar förra veckans intervall.

| Inställning | Vad den gör | Standard |
| --- | --- | --- |
| **Känslighet** | Hur långt utanför det vanliga intervallet ett fönster måste vara: 4 standardavvikelser vid Låg, 3 vid Medel, 2 vid Hög. | Medel |
| **Baslinjefönster** (under **Fler fält**) | Hur mycket historik som används för att lära: 14, 28, 60 eller 90 dagar. | 14 dagar |
| **Standardavvikelser** (under **Fler fält**) | Ett eget tal i stället för det **Känslighet** ställer in. | Tomt |
| **Minsta antal undantag** (under **Fler fält**) | Det minsta antalet undantag i ett fönster som kan larma: 20 vid Låg, 10 vid Medel, 5 vid Hög. | Tomt |

- **Den använder dina filter.** Historiken läses med monitorns egna filter, så en monitor på en undantagstyp jämförs med den typens historik, och lösta och arkiverade undantag hålls utanför båda.
- **Lugn tid räknas.** Ett fönster utan undantag är en del av det normala, så en lugn tjänsts intervall förblir litet. Dess första undantag larmar inte, på grund av **Minsta antal undantag**, men en verklig skur gör det.
- **En ny tjänst väntar.** Tills en tjänst har två veckors historik lär sig kriteriet fortfarande och utlöses inte, hur många undantag den än kastar. Historiken når bara så långt tillbaka som OneUptime sparar undantag: 15 dagar om du inte har ändrat det, och en tjänst som sparas kortare än två veckor har aldrig tillräckligt.
- **Larmet säger varför.** Det anger det förväntade intervallet och hur långt utanför det fönstret var. Varje kontroll skriver detsamma i **Statustidslinje**, eller att den fortfarande lär sig.

## Genomgånget exempel: bara produktionsundantag

Du vill ha en incident varje gång API:et kastar ett undantag i produktion, och ingenting för staging. Du väljer **Alla undantag**, ställer in **Miljöer** på `production`, behåller **Tidsfönster** på **Senaste 5 minuterna** och väljer **Deklarera en incident** under **Vad som händer**. Under de senaste fem minuterna:

| Undantag | Miljö | Tillstånd | Räknas? |
| --- | --- | --- | --- |
| `TypeError` × 3 | `production` | Aktivt | Ja: 3 |
| `TypeError` × 40 | `staging` | Aktivt | Nej: en annan miljö |
| `TimeoutError` × 2 | ingen | Aktivt | Nej: ingen miljö |
| `NullReferenceException` × 4 | `production` | Löst efter att de inträffade | Nej: löst |

**Antal undantag** är 3, så **Fler än** `0` matchar: monitorn går offline och en incident deklareras. När fem minuter har gått utan något aktivt produktionsundantag slutar regeln matcha, monitorn går tillbaka till sin standardstatus och incidenten löser sig själv.

## Felsökning

:::details Undantag visas i utforskaren, men monitorn räknar 0
Jämför värdet i **Miljöer** med utforskarens filter `env:`: jämförelsen är exakt och skiljer på versaler och gemener, och undantag utan miljö utelämnas när filtret är angivet. Kontrollera sedan om de undantagen är lösta eller arkiverade. Öppna monitorns sida **Kriterier** (under **Konfiguration**) och klicka på **Redigera kriterier**: **Matchande undantag** visar vad filtren matchar.
:::

:::details Incidenten löstes när jag löste undantaget
Det är förväntat. Lösta undantag räknas inte, så antalet sjönk och kriteriet slutade matcha. Om undantaget inträffar igen blir det olöst och räknas igen. Aktivera **Inkludera lösta undantag** för att räkna dem ändå.
:::

:::details Ett filter på undantagstyp matchar ingenting
**Undantagstyper** jämförs exakt med det typnamn som undantaget rapporterades med, som `TypeError`. Kopiera typen från undantagsutforskaren.
:::

:::details En regel för toppar i undantag larmar aldrig
Titta i **Statustidslinje**: Där står det förväntade intervallet, antalet som krävs för att larma, eller att regeln fortfarande lär sig. En tjänst behöver två veckors historik, så en lagringstid under två veckor gör att den fortsätter lära sig. Om antalet håller sig under **Minsta antal undantag**, sänk det under **Fler fält** eller välj en högre **Känslighet**.
:::

## Nästa steg

:::cards
- [Spårningsövervakning](/docs/monitor/traces-monitor): Varnas om misslyckade spans och slutpunkter.
- [Loggövervakning](/docs/monitor/logs-monitor): Varnas om loggvolym och logginnehåll.
- [Incident- och larmmallar](/docs/monitor/incident-alert-templating): Skriv användbara titlar och beskrivningar för larm.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Skicka undantag till OneUptime.
:::
