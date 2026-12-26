# Användaråsidosättningar

Medan någon är borta skickar en användaråsidosättning de utlarmningar som skulle ha nått personen till den som täcker upp för hen, under en bestämd tid. Om ingen är utsedd att täcka upp hoppar den i stället över personen: vart och ett av hens pass i ett jourschema går till nästa person i rotationen. Använd en för en semester, en sjukdag eller ett bytt pass.

:::cards
- [Så ändrar en åsidosättning en utlarmning](#så-ändrar-en-åsidosättning-en-utlarmning): Vem som larmas i stället, och när.
- [Lägg till en åsidosättning](#lägg-till-en-åsidosättning): Vem som är borta, vem som täcker upp, från när och till när.
- [Redigera en åsidosättning](#redigera-en-åsidosättning): Ändra vem som täcker upp, eller när den börjar och slutar.
- [Avsluta en åsidosättning tidigare](#avsluta-en-åsidosättning-tidigare): Ta tillbaka någon innan åsidosättningen slutar.
- [Varje policy, eller en](#varje-policy-eller-en): Var du lägger till en åsidosättning, och vilken som vinner.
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

- Står någon under **Vem täcker upp?** får den personen alla utlarmningar till den som är borta, från varje schema, team och regel som åsidosättningen gäller för. Utlarmningen når hen via hens egna personliga jourregler.
- Finns ingen som täcker upp hoppas personen över. I ett jourschema går vart och ett av hens pass till nästa person i rotationen som inte är borta; om alla i ett lager är borta tar lagren under över. En regel som nämner personen direkt, eller via ett team, larmar inte hen, och policyns körning visar att hen är borta, och till när.
- Åsidosättningar kedjas inte. Om den som täcker upp också är borta är det ändå hen som larmas för den person hen täcker upp för.
- Någon som är inbjuden men ännu inte har gått med i projektet kan väljas under **Vem täcker upp?**, men inget larmar hen förrän hen har accepterat sin inbjudan, så tills dess larmas ingen i stället för den som är borta, och larmen går fortfarande till den personen. Formuläret säger det så fort du väljer hen, och det gör också raden som policyns kanaler och flöde får: "🔁 Added an override on Payments: Ivy covers for @ana from Mon at 9:00 AM to Fri at 5:00 PM, but Ivy hasn't joined the project yet, so nobody is paged in place of @ana until they do."

När åsidosättningen tar slut är utlarmningarna personens egna igen. **Tidslinje för jourscheman**, ett schemas lager och kalenderflödena visar alla vem som har varje pass som täcks upp.

## Lägg till en åsidosättning

:::steps
### Öppna åsidosättningarna

Gå till **Jour → Scheman → Användaråsidosättningar** för att täcka upp för någon i varje jourpolicy, eller till en policys egen sida **Användaråsidosättningar**, under **Avancerad**, för att täcka upp för personen bara i den policyn. Klicka på **Lägg till Användaråsidosättning**.

### Ange vem som är borta

**Vem är borta?** börjar med dig, eftersom det vanligaste är att lägga in din egen ledighet. Välj någon annan för att ordna ersättare åt hen.

### Ange vem som täcker upp

Låt **Vem täcker upp?** stå kvar på **Nästa person i rotationen** för att hoppa över personen, eller välj kollegan som tar alla hens utlarmningar. Den som är borta erbjuds inte.

### Ställ in tiden

**Börjar** är nu om du inte väljer en annan tid. Ställ in **Slutar** på när personen är tillbaka: det måste vara efter starten. Klicka på **Lägg till Användaråsidosättning**.
:::

Varje åsidosättning är en rad: **Borta**, **Täcks av**, **Börjar** och **Slutar**, filtrerad efter start och slut. **Täcks av** visar **Nästa person i rotationen** när personen hoppas över.

## Redigera en åsidosättning

Klicka på **Redigera** på en åsidosättnings rad, på någon av de två sidorna **Användaråsidosättningar** eller i listan över användaråsidosättningar på schemats sida **Lager**. Formuläret öppnas med åsidosättningen som den sparades: ändra den och klicka på **Spara ändringar**.

- **Vem täcker upp?** kan ändras tills åsidosättningen slutar. Ställ tillbaka den på **Nästa person i rotationen** för att hoppa över personen i stället.
- **Börjar** kan flyttas tills åsidosättningen börjar och stannar sedan som den är. **Slutar** kan flyttas tills åsidosättningen slutar: använd **Avsluta nu** för att avsluta den nu. Ingen av dem kan flyttas till det förflutna.
- **Vem är borta?** kan inte ändras. Lägg till en ny åsidosättning för någon annan.

En åsidosättning som har slutat kan inte längre ändras: dess **Redigera** är låst och säger varför. OneUptimes mobilapp redigerar åsidosättningar enligt samma regler.

## Avsluta en åsidosättning tidigare

För att ta tillbaka någon innan åsidosättningen slutar klickar du på **Avsluta nu**: i menyn på åsidosättningens rad på någon av de två sidorna **Användaråsidosättningar**, bredvid den i listan över användaråsidosättningar på schemats sida **Lager**, eller under **Slutar** i dess redigeringsformulär. Den frågar först och säger vad som händer med den tid som är kvar: den som täcker upp slutar täcka upp för personen, eller så hoppas personen inte längre över, och från och med då är utlarmningarna personens egna igen. Åsidosättningen slutar sedan direkt.

**Avsluta nu** erbjuds bara medan en åsidosättning pågår: en som inte har börjat än har inget att avsluta, så ta bort den i stället. Mobilappen avslutar en pågående åsidosättning på samma sätt.

## Varje policy, eller en

| Tillagd under | Kort | Gäller för |
| --- | --- | --- |
| **Jour → Scheman → Användaråsidosättningar** | **Globala användaråsidosättningar** | Varje jourpolicy i projektet |
| En policys **Användaråsidosättningar** | **Jourpolicyns användaråsidosättningar** | Bara den policyn |

Två åsidosättningar för samma person får inte överlappa på samma policy, inte heller när båda är globala. Formuläret, och **Hoppa över till…** i ett schemas lager, säger det bredvid tiderna så snart de är valda, med **Redigera den åsidosättningen** för att ändra den andra i stället. Den ena kan sluta när nästa börjar.

En policys egen åsidosättning får överlappa en global för samma person: på den policyn används dess egen medan båda gäller, och formuläret säger det. En utlarmning utan policy, från ett arbetsflöde eller från chatt, följer bara de globala åsidosättningarna.

Åsidosättningar som redan överlappade före den här regeln förblir som de är. Båda är märkta **Överlappar**, som säger vilken som används: en som anger vem som täcker upp före en som hoppar över, sedan den som börjar först, sedan den som lades till först. Båda kan ändå kortas eller avslutas med **Avsluta nu**: bara en ändring som lägger till tid omfattas av regeln.

## Andra sätt att lägga till en

- Från ett schema: fäll ut ett lager på schemats sida **Lager** och klicka på **Hoppa över till…** bredvid en person. Det öppnar samma formulär med personen borta och rotationen som täcker upp, som en global åsidosättning. Se [När någon är borta](/docs/on-call/schedules#när-någon-är-borta).
- Från dina kommande pass: **Hitta ersättare** på ett av dina pass, under **Användarinställningar → Profil och kalender → Kalenderflöde**, öppnar formuläret med dig som borta under passets tider, så att bara **Vem täcker upp?** återstår. Se [Kommande pass och ersättare](/docs/on-call/calendar-feeds#kommande-pass-och-ersättare).

När någon lämnar projektet tas varje åsidosättning som nämner hen och inte har tagit slut än bort, på båda sidor.

## Vem som får lägga till åsidosättningar

**Projektägare**, **Projektadministratör**, **Projektmedlem**, **Jouradministratör** och **Jourmedlem** får lägga till, redigera och ta bort åsidosättningar; **Tittare** och **Jourtittare** får se dem. I en anpassad roll heter behörigheterna **Create On-Call Policy User Override**, **Edit On-Call Policy User Override**, **Delete On-Call Policy User Override** och **Read On-Call Policy User Override**. På **Tidslinje för jourscheman** ser bara personer som får läsa åsidosättningar vems pass som täcks upp.

En åsidosättning på en policy följer policyns omfattning. Ge ett team **Jourmedlem** begränsad till de policyer det äger, eller till sin etikett, så lägger dess medlemmar till, redigerar och tar bort åsidosättningar bara på de policyerna. En global åsidosättning gäller för varje policy, även ett annat teams, så att lägga till, redigera eller ta bort en kräver behörigheten för åsidosättningar över hela projektet. Med en snävare behörighet är **Lägg till Användaråsidosättning**, **Redigera**, **Avsluta nu** och **Ta bort** under **Jour → Scheman → Användaråsidosättningar** låsta och säger varför. **Hoppa över till…** i ett schemas lager och **Hitta ersättare** på dina kommande pass, som lägger till globala åsidosättningar, erbjuder i stället de policyer du får lägga till åsidosättningar på, med en åsidosättning per policy, och det gör även ersättaren i mobilappen; där du inte får på någon av dem är de låsta och säger varför. Teamet lägger till sina åsidosättningar på varje policys egen sida **Användaråsidosättningar**. Detsamma gäller API:et: en åsidosättning utan `onCallDutyPolicyId` avvisas för en behörighet som är begränsad till etiketter eller till ägda policyer.

Vill du låta ett team ordna ersättare bara bland sina egna, ger du det **Manage On-Call Policy User Overrides for Own Team**, direkt eller genom en anpassad roll. Dess medlemmar lägger då till, redigerar och tar bort åsidosättningar bara när personen som är borta och personen som täcker upp var för sig är med i ett av deras team som har fått behörigheten; deras andra team räknas inte. **Vem är borta?** och **Vem täcker upp?** visar bara personerna i de teamen och säger varför, och **Redigera**, **Avsluta nu** och **Ta bort** är låsta och säger varför på en åsidosättning som nämner någon annan. **Hoppa över till…** i ett schemas lager är låst bredvid alla andra och säger varför, och mobilappen visar och låser på samma sätt. För att se åsidosättningarna behöver de fortfarande **Read On-Call Policy User Override**, eller en roll som har den, som **Jourtittare**. API:et, Terraform och mobilappen följer samma regel; en API-nyckel är inte med i något team och når ingen med den. Den som också har **Jourmedlem**, eller en annan behörighet som når alla, begränsas inte av den.

I OneUptime Cloud kräver användaråsidosättningar abonnemanget **Growth**.

## API

Användaråsidosättningar är resursen `/api/on-call-duty-policy-user-override`:

| Fält | Vad det innehåller |
| --- | --- |
| `overrideUserId` | Personen som är borta. Obligatoriskt. |
| `routeAlertsToUserId` | Personen som täcker upp. Utelämna det för att i stället hoppa över personen. |
| `startsAt`, `endsAt` | När åsidosättningen börjar och slutar. Båda är obligatoriska, och slutet kommer efter starten. |
| `onCallDutyPolicyId` | Policyn den gäller för. Utelämna det för en global åsidosättning. |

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

En åsidosättning där personen som är borta och den som täcker upp är samma person avvisas, liksom en som slutar innan den börjar. Detsamma gäller en som överlappar en annan åsidosättning för samma person på samma policy, eller när båda är globala: avvisningen anger den som den överlappar.

För att ändra en åsidosättning skickar du `PUT /api/on-call-duty-policy-user-override/<override-id>` med fälten som ska ändras i `data`: `routeAlertsToUserId` (`null` för att hoppa över personen i stället), `startsAt` och `endsAt`. `overrideUserId` och `onCallDutyPolicyId` kan inte ändras. En åsidosättning som har slutat kan inte ändras, inte heller starten på en som redan har börjat, och en tid som ändras kan inte flyttas till det förflutna.

För att avsluta en pågående åsidosättning skickar du `POST /api/on-call-duty-policy-user-override/<override-id>/end-now`. Den slutar enligt serverns klocka, och svaret ger dess nya `endsAt`. En som inte har börjat än, eller som redan har slutat, avvisas.

## Felsökning

:::details Personen på semester larmades ändå
Kontrollera var åsidosättningen lades till. En på en policys sida **Användaråsidosättningar** gäller bara den policyn, och andra policyer larmar fortfarande personen: lägg till den under **Jour → Scheman → Användaråsidosättningar** för att täcka varje policy. Kontrollera också **Börjar** och **Slutar**: tiderna visas i din tidszon.
:::

:::details Den som täcker upp larmades inte heller
Hen nås via sina egna personliga jourregler och verifierade metoder. Slå upp hen under **Jour → Beredskap**, och kontrollera körningen i policyns **Exekveringsloggar**.
:::

:::details Jag kan inte lägga till en åsidosättning
Det kräver en av rollerna ovan, och i OneUptime Cloud abonnemanget **Growth**. En global åsidosättning kräver rollen över hela projektet: är ditt teams roll begränsad till dess egna policyer eller till några etiketter, lägg till åsidosättningen på policyns egen sida **Användaråsidosättningar**. **Hoppa över till…**, **Hitta ersättare** och mobilappen erbjuder då bara de policyer du får lägga till åsidosättningar på, och är låsta där du inte får på någon av dem.
:::

:::details En åsidosättning kan inte sparas eftersom den överlappar en annan
Personen har redan en åsidosättning under några av de tiderna: på samma policy, eller en global när även den här är global. Klicka på **Redigera den åsidosättningen** under **Slutar** för att ändra den i stället, eller välj tider som inte överlappar den.
:::

## Nästa steg

:::cards
- [Jourscheman](/docs/on-call/schedules): Rotationer, lager och att hoppa över någon i ett lager.
- [Tidslinje för jourscheman](/docs/on-call/schedule-timeline): Se varje pass som täcks upp i alla scheman.
- [Kalenderflöden](/docs/on-call/calendar-feeds): Hitta en ersättare för ett av dina egna pass.
:::
