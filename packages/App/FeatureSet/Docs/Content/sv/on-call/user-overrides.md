# Användaråsidosättningar

Medan någon är borta skickar en användaråsidosättning de utlarmningar som skulle ha nått personen till den som täcker upp för hen, under en bestämd tid. Om ingen är utsedd att täcka upp hoppar den i stället över personen: vart och ett av hens pass i ett jourschema går till nästa person i rotationen. Använd en för en semester, en sjukdag eller ett bytt pass.

:::cards
- [Så ändrar en åsidosättning en utlarmning](#så-ändrar-en-åsidosättning-en-utlarmning): Vem som larmas i stället, och när.
- [Lägg till en åsidosättning](#lägg-till-en-åsidosättning): Vem som är borta, vem som täcker upp, från när och till när.
- [Redigera en åsidosättning](#redigera-en-åsidosättning): Ändra vem som täcker upp, eller när den börjar och slutar.
- [Avsluta en åsidosättning tidigare](#avsluta-en-åsidosättning-tidigare): Ta tillbaka någon innan åsidosättningen slutar.
- [Ett schema, en policy eller alla](#ett-schema-en-policy-eller-alla): Var du lägger till en åsidosättning, och vilken som vinner.
- [Andra sätt att lägga till en](#andra-sätt-att-lägga-till-en): Från ett schema och från dina kommande pass.
:::

## Så ändrar en åsidosättning en utlarmning

```mermaid title="Vad en åsidosättning gör med en utlarmning"
flowchart TB
    page["En regel larmar<br/>någon"] --> away{"Har hen en aktiv<br/>åsidosättning?"}
    away -->|"Nej"| them["Hen larmas"]
    away -->|"Ja"| cover{"Anger den vem<br/>som täcker upp?"}
    cover -->|"Ja"| covering["Den som täcker upp<br/>larmas i stället"]
    cover -->|"Nej"| skip["Hen hoppas över"]
```

Medan en åsidosättning gäller, från dess start till dess slut:

- Står någon under **Vem täcker upp?** får den personen alla utlarmningar till den som är borta, från varje schema, team och regel som åsidosättningen gäller för. Utlarmningen når hen så som hens ”Så når man mig” säger.
- Finns ingen som täcker upp hoppas personen över. I ett jourschema går vart och ett av hens pass till nästa person i rotationen som inte är borta; om alla i ett lager är borta tar lagren under över. En regel som nämner personen direkt, eller via ett team, larmar inte hen heller, om inte åsidosättningen bara gäller ett enda schema. Policyns körning visar att hen är borta, och till när.
- Åsidosättningar kedjas inte. Om den som täcker upp också är borta är det ändå hen som larmas för den person hen täcker upp för.
- Någon som är inbjuden men ännu inte har gått med i projektet kan väljas under **Vem täcker upp?**, men inget larmar hen förrän hen har accepterat sin inbjudan, så tills dess har den som är borta fortfarande jour och larmas som förut. Formuläret säger det så fort du väljer hen, och det gör också raden som policyns kanaler och flöde får: "🔁 Added an override on Payments: Ivy covers for @ana from Mon at 9:00 AM to Fri at 5:00 PM, but Ivy hasn't joined the project yet, so @ana is still paged until they do." När ett pass för den som är borta börjar, eller åsidosättningen börjar under ett pass, får personen veta att hen har jour, och varför. Går Ivy med under passet tar Ivy över det, och båda får veta det.

När åsidosättningen tar slut är utlarmningarna personens egna igen. **Tidslinje för jourscheman**, ett schemas lager och kalenderflödena visar alla vem som har varje pass som täcks upp.

## Lägg till en åsidosättning

:::steps
### Öppna åsidosättningarna

För att täcka upp för någon i ett enda schema öppnar du schemats sida **Åsidosättningar** och klickar på **Lägg till åsidosättning**. För att täcka upp för personen i varje jourpolicy går du till **Jour → Scheman → Användaråsidosättningar**; för att täcka upp i en enda policy går du till policyns egen sida **Användaråsidosättningar**, under **Avancerad**. Klicka där på **Lägg till Användaråsidosättning**.

### Ange var den gäller

På ett schemas sida börjar **Gäller för** på **Det här schemat**: åsidosättningen ändrar vem som har jour i det schemat, oavsett vilka policyer som använder det. Inget annat schema ändras. Välj **Alla policyer** för någon som är borta helt och hållet. Välj en av policyerna som använder schemat om det bara gäller utlarmningarna från den policyn. De två sidorna **Användaråsidosättningar** frågar inte om det: åsidosättningarna där gäller för varje policy, eller för den policy som sidan hör till.

### Ange vem som är borta

**Vem är borta?** börjar med dig, eftersom det vanligaste är att lägga in din egen ledighet. Välj någon annan för att ordna ersättare åt hen.

### Ange vem som täcker upp

Låt **Vem täcker upp?** stå kvar på **Nästa person i rotationen** för att hoppa över personen, eller välj kollegan som tar alla hens utlarmningar. Den som är borta erbjuds inte.

### Ställ in tiden

**Börjar** är nu om du inte väljer en annan tid. Ställ in **Slutar** på när personen är tillbaka: det måste vara efter starten. Klicka på **Lägg till Användaråsidosättning**.
:::

Varje åsidosättning är en rad: **Borta**, **Täcks av**, **Börjar** och **Slutar**, filtrerad efter start och slut. **Täcks av** visar **Nästa person i rotationen** när personen hoppas över. Ett schemas sida **Åsidosättningar** visar varje åsidosättning som ändrar vem som har jour i det, och **Gäller för** säger vilket schema eller vilken policy var och en är för, och vad den ändrar i övrigt.

## Redigera en åsidosättning

Klicka på **Redigera** på en åsidosättnings rad, på ett schemas sida **Åsidosättningar**, på någon av de två sidorna **Användaråsidosättningar** eller i listan över användaråsidosättningar på schemats sida **Lager**. Formuläret öppnas med åsidosättningen som den sparades: ändra den och klicka på **Spara ändringar**.

- **Vem täcker upp?** kan ändras tills åsidosättningen slutar. Ställ tillbaka den på **Nästa person i rotationen** för att hoppa över personen i stället.
- **Börjar** kan flyttas tills åsidosättningen börjar och stannar sedan som den är. **Slutar** kan flyttas tills åsidosättningen slutar: använd **Avsluta nu** för att avsluta den nu. Ingen av dem kan flyttas till det förflutna.
- **Vem är borta?** kan inte ändras, och du kan inte heller ändra var åsidosättningen gäller. Lägg till en ny åsidosättning i båda fallen.

En åsidosättning som har slutat kan inte längre ändras: dess **Redigera** är låst och säger varför. OneUptimes mobilapp redigerar åsidosättningar enligt samma regler.

## Avsluta en åsidosättning tidigare

För att ta tillbaka någon innan åsidosättningen slutar klickar du på **Avsluta nu**: i menyn på åsidosättningens rad på ett schemas sida **Åsidosättningar** eller på någon av de två sidorna **Användaråsidosättningar**, bredvid den i listan över användaråsidosättningar på schemats sida **Lager**, eller under **Slutar** i dess redigeringsformulär. Den frågar först och säger vad som händer med den tid som är kvar: den som täcker upp slutar täcka upp för personen, eller så hoppas personen inte längre över, och från och med då är utlarmningarna personens egna igen. Åsidosättningen slutar sedan direkt.

**Avsluta nu** erbjuds bara medan en åsidosättning pågår: en som inte har börjat än har inget att avsluta, så ta bort den i stället. Mobilappen avslutar en pågående åsidosättning på samma sätt.

## Ett schema, en policy eller alla

| Tillagd under | Kort | Gäller för |
| --- | --- | --- |
| Ett schemas **Åsidosättningar** | **Åsidosättningar** | Bara det schemat, oavsett vilka policyer som använder det |
| **Jour → Scheman → Användaråsidosättningar** | **Globala användaråsidosättningar** | Varje jourpolicy i projektet, i varje schema |
| En policys **Användaråsidosättningar** | **Jourpolicyns användaråsidosättningar** | Bara den policyn, i varje schema den använder |

En åsidosättning på ett schema hör till schemat: varje policy som använder schemat följer åsidosättningen, även en som börjar använda schemat senare. Den ändrar bara vem som har jour där, så en regel som nämner personen direkt, eller via ett team, larmar hen fortfarande. För att täcka ett enda pass i ett enda schema lägger du till åsidosättningen där: en policys egen åsidosättning ändrar varje schema som policyn använder.

Två åsidosättningar för samma person får inte överlappa på samma schema eller på samma policy, inte heller när båda är globala. Formuläret, och **Hoppa över till…** i ett schemas lager, säger det bredvid tiderna så snart de är valda, med **Redigera den åsidosättningen** för att ändra den andra i stället. Den ena kan sluta när nästa börjar.

En snävare åsidosättning får överlappa en bredare, och medan båda gäller används den snävaste: först schemats egen, sedan policyns egen när utlarmningen kommer från en policy, och sist en global. Formuläret säger det. En utlarmning utan policy, från ett arbetsflöde eller från chatt, följer ingen policys åsidosättningar.

Åsidosättningar som redan överlappade före den här regeln förblir som de är. Båda är märkta **Överlappar**, som säger vilken som används: en som anger vem som täcker upp före en som hoppar över, sedan den som börjar först, sedan den som lades till först. Båda kan ändå kortas eller avslutas med **Avsluta nu**: bara en ändring som lägger till tid omfattas av regeln.

## Andra sätt att lägga till en

- Från ett schema: fäll ut ett lager på schemats sida **Lager** och klicka på **Hoppa över till…** bredvid en person. Det öppnar samma formulär för det schemat, med personen borta och rotationen som täcker upp. Se [När någon är borta](/docs/on-call/schedules#när-någon-är-borta).
- Från dina kommande pass: **Hitta ersättare** på ett av dina pass, under **Användarinställningar → Profil och kalender → Kalenderflöde**, öppnar formuläret för passets schema, med dig som borta under passets tider, så att bara **Vem täcker upp?** återstår. Se [Kommande pass och ersättare](/docs/on-call/calendar-feeds#kommande-pass-och-ersättare).

När någon lämnar projektet tas varje åsidosättning som nämner hen och inte har tagit slut än bort, på båda sidor.

## Vem som får lägga till åsidosättningar

**Projektägare**, **Projektadministratör**, **Projektmedlem**, **Jouradministratör** och **Jourmedlem** får lägga till, redigera och ta bort åsidosättningar; **Tittare** och **Jourtittare** får se dem. I en anpassad roll heter behörigheterna **Create On-Call Policy User Override**, **Edit On-Call Policy User Override**, **Delete On-Call Policy User Override** och **Read On-Call Policy User Override**. På **Tidslinje för jourscheman** ser bara personer som får läsa åsidosättningar vems pass som täcks upp.

En åsidosättning på ett schema eller på en policy följer schemats eller policyns omfattning. Ge ett team **Jourmedlem** begränsad till det som teamet äger, eller till sin etikett, så lägger dess medlemmar till, redigerar och tar bort åsidosättningar bara på de schemana och policyerna. En global åsidosättning gäller för varje policy, även ett annat teams, så att lägga till, redigera eller ta bort en kräver behörigheten för åsidosättningar över hela projektet. Med en snävare behörighet är **Lägg till Användaråsidosättning**, **Redigera**, **Avsluta nu** och **Ta bort** under **Jour → Scheman → Användaråsidosättningar** låsta och säger varför. Ett schemas sida **Åsidosättningar**, **Hoppa över till…** i dess lager, **Hitta ersättare** på dina kommande pass och ersättaren i mobilappen erbjuder bara det du får lägga till åsidosättningar på: schemat eller policyerna som använder det. Där du inte får på någon av dem är de låsta och säger varför. Detsamma gäller API:et: en åsidosättning som varken har ett `onCallDutyPolicyScheduleId` eller ett `onCallDutyPolicyId` avvisas för en behörighet som är begränsad till etiketter eller till det som ett team äger.

Vill du låta ett team ordna ersättare bara bland sina egna, ger du det **Manage On-Call Policy User Overrides for Own Team**, direkt eller genom en anpassad roll. Dess medlemmar lägger då till, redigerar och tar bort åsidosättningar bara när personen som är borta och personen som täcker upp var för sig är med i ett av deras team som har fått behörigheten; deras andra team räknas inte. **Vem är borta?** och **Vem täcker upp?** visar bara personerna i de teamen och säger varför, och **Redigera**, **Avsluta nu** och **Ta bort** är låsta och säger varför på en åsidosättning som nämner någon annan. **Hoppa över till…** i ett schemas lager är låst bredvid alla andra och säger varför, och mobilappen visar och låser på samma sätt. För att se åsidosättningarna behöver de fortfarande **Read On-Call Policy User Override**, eller en roll som har den, som **Jourtittare**. API:et, Terraform och mobilappen följer samma regel; en API-nyckel är inte med i något team och når ingen med den. Den som också har **Jourmedlem**, eller en annan behörighet som når alla, begränsas inte av den.

I OneUptime Cloud kräver användaråsidosättningar abonnemanget **Growth**.

## API

Användaråsidosättningar är resursen `/api/on-call-duty-policy-user-override`:

| Fält | Vad det innehåller |
| --- | --- |
| `overrideUserId` | Personen som är borta. Obligatoriskt. |
| `routeAlertsToUserId` | Personen som täcker upp. Utelämna det för att i stället hoppa över personen. |
| `startsAt`, `endsAt` | När åsidosättningen börjar och slutar. Båda är obligatoriska, och slutet kommer efter starten. |
| `onCallDutyPolicyScheduleId` | Schemat den gäller för, oavsett vilka policyer som använder schemat. Ange antingen ett schema eller en policy, inte båda. |
| `onCallDutyPolicyId` | Policyn den gäller för. Utelämna både schemat och policyn för en global åsidosättning. |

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

En åsidosättning där personen som är borta och den som täcker upp är samma person avvisas, liksom en som slutar innan den börjar och en som anger både ett schema och en policy. Detsamma gäller en som överlappar en annan åsidosättning för samma person på samma schema, på samma policy, eller när båda är globala: avvisningen anger den som den överlappar.

En åsidosättning på ett schema har inget `onCallDutyPolicyId`, och det har inte en global heller. För att bara få de globala ber du om dem som varken har ett `onCallDutyPolicyId` eller ett `onCallDutyPolicyScheduleId`.

För att ändra en åsidosättning skickar du `PUT /api/on-call-duty-policy-user-override/<override-id>` med fälten som ska ändras i `data`: `routeAlertsToUserId` (`null` för att hoppa över personen i stället), `startsAt` och `endsAt`. `overrideUserId`, `onCallDutyPolicyScheduleId` och `onCallDutyPolicyId` kan inte ändras. En åsidosättning som har slutat kan inte ändras, inte heller starten på en som redan har börjat, och en tid som ändras kan inte flyttas till det förflutna.

För att avsluta en pågående åsidosättning skickar du `POST /api/on-call-duty-policy-user-override/<override-id>/end-now`. Den slutar enligt serverns klocka, och svaret ger dess nya `endsAt`. En som inte har börjat än, eller som redan har slutat, avvisas.

## Felsökning

:::details Personen på semester larmades ändå
Kontrollera var åsidosättningen gäller. Är den för ett enda schema gäller den bara personens pass i det schemat; är den på en policys sida **Användaråsidosättningar** gäller den bara den policyn. Andra scheman och policyer larmar då fortfarande personen: lägg till den under **Jour → Scheman → Användaråsidosättningar** för att täcka upp överallt. Kontrollera också **Börjar** och **Slutar**: tiderna visas i din tidszon.
:::

:::details Att täcka upp i ett schema ändrade även ett annat
Åsidosättningen hörde till en policy eller var global, och båda sorterna ändrar varje schema de når. Ta bort den, eller avsluta den med **Avsluta nu**, och lägg till en på schemats sida **Åsidosättningar**, där **Gäller för** börjar på **Det här schemat**.
:::

:::details Den som täcker upp larmades inte heller
Hen nås via sitt ”Så når man mig” och sina verifierade metoder. Slå upp hen under **Jour → Beredskap**, och kontrollera körningen i policyns **Exekveringsloggar**.
:::

:::details Jag kan inte lägga till en åsidosättning
Det kräver en av rollerna ovan, och i OneUptime Cloud abonnemanget **Growth**. En global åsidosättning kräver rollen över hela projektet: är ditt teams roll begränsad till det som teamet äger, eller till några etiketter, lägg till åsidosättningen på schemats sida **Åsidosättningar** eller på policyns egen sida **Användaråsidosättningar**. **Hoppa över till…**, **Hitta ersättare** och mobilappen erbjuder då bara det schema och de policyer du får lägga till åsidosättningar på, och är låsta där du inte får på någon av dem.
:::

:::details En åsidosättning kan inte sparas eftersom den överlappar en annan
Personen har redan en åsidosättning under några av de tiderna: på samma schema, på samma policy, eller en global när även den här är global. Klicka på **Redigera den åsidosättningen** under **Slutar** för att ändra den i stället, eller välj tider som inte överlappar den.
:::

## Nästa steg

:::cards
- [Jourscheman](/docs/on-call/schedules): Rotationer, lager och att hoppa över någon i ett lager.
- [Tidslinje för jourscheman](/docs/on-call/schedule-timeline): Se varje pass som täcks upp i alla scheman.
- [Kalenderflöden](/docs/on-call/calendar-feeds): Hitta en ersättare för ett av dina egna pass.
:::
