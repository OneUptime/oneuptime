# Microsoft Teams

Anslut OneUptime till Microsoft Teams för att publicera incidenter, larm, episoder, schemalagt underhåll, monitorer och jouruppdateringar i dina kanaler och chattar, ge varje incident en egen kanal och låta responders agera från Teams: bekräfta, lösa, lägga till anteckningar, larma jouren, deklarera incidenter och fråga OneUptime AI.

:::cards
- [Anslut Microsoft Teams](#anslut-microsoft-teams): Administratörsmedgivande, din inloggning och appen i varje team.
- [Be alla att ansluta](#be-alla-att-ansluta): Skicka ett meddelande till varje medlem som inte har anslutit sitt konto, i ett svep.
- [Aviseringsregler](#aviseringsregler): Bestäm vilka händelser som publiceras var, och vilka som får en egen kanal.
- [Prata med OneUptime-boten](#prata-med-oneuptime-boten): Kommandon, frågor och formulär i en chatt med boten.
- [Jourtaggar](#jourtaggar): Håll ett teams tagg lika med dem som har jour, och larma den.
- [Agera på incidenter, larm och händelser från Microsoft Teams](#agera-på-incidenter-larm-och-händelser-från-microsoft-teams): Knapparna på OneUptimes kort.
:::

## Så fungerar det

```mermaid title="Från en händelse i OneUptime till ett kort i Microsoft Teams"
flowchart TB
    event["En incident, ett larm eller en händelse<br/>skapas eller ändras"] --> rules{"Aviseringsregler<br/>vars villkor matchar"}
    rules -->|"En kanal<br/>för varje"| own["En egen kanal<br/>i det team du väljer"]
    rules -->|"Publicera i en befintlig<br/>kanal eller chatt"| existing["Dina kanaler och chattar"]
    own --> card["Ett kort med knappar"]
    existing --> card
    card -->|"En responder trycker på en"| change["Ändringen görs i OneUptime,<br/>som den respondern"]
```

Tre saker får det här att fungera:

- **Projektets anslutning**, gjord en gång: en Microsoft 365-administratör ger medgivande till OneUptime-appen för din organisation.
- **OneUptime-appen i varje team** som du vill ha aviseringar i. Microsoft låter bara boten publicera i ett team som den har lagts till i.
- **Varje persons egen anslutning**: personens Microsoft Teams-konto länkat till personens OneUptime-konto. Knappar, kommandon och reaktioner agerar som den personen, med personens behörigheter i projektet.

En Microsoft 365-organisation kan vara ansluten till mer än ett projekt, till exempel produktion och staging. Ett korts knapp agerar i det projekt kortet skickades för, till exempel projektet för den incident kortet gäller. Ett meddelande till boten agerar i projektet för den kanal det skickas i, till exempel en incidents kanal, annars i det enda projekt där avsändarens Microsoft Teams-konto är anslutet. När inget visar vilket frågar boten avsändaren vilket projekt personen menar, med en knapp för varje projekt personen är med i, och fortsätter där så snart personen har valt. I en konversation med OneUptime AI gäller valet för följdfrågorna tills det har gått en timme utan någon, och svaren säger vilket projekt de kommer från. Inom den timmen ställer **Ask in another project** avsändarens senaste fråga igen i ett annat av personens projekt: direkt när personen har ett annat, annars efter att ha frågat vilket. I en personlig chatt erbjuder boten det som en knapp vid skrivfältet.

## Innan du börjar

- **En roll som får ansluta projektet:** **Projektägare**, **Projektadministratör** eller **Projektmedlem**. Att avinstallera kräver **Projektägare** eller **Projektadministratör**.
- **En Microsoft 365-administratör** som ger administratörsmedgivande, en gång för hela organisationen.
- **Growth-planen på OneUptime Cloud** för aviseringsregler och sammanfattningar. Se [Aviseringsregler under Growth-planen](#aviseringsregler-under-growth-planen).
- **På en egenvärdad server,** först en Teams-bot som är konfigurerad för den. Se [Microsoft Teams-integration](/docs/self-hosted/microsoft-teams-integration).

## Anslut Microsoft Teams

:::steps
### Ge administratörsmedgivande

Gå till **Projektinställningar** > **Arbetsyta** > **Microsoft Teams** och klicka på **Bevilja administratörssamtycke**. En Microsoft 365-administratör loggar in och tillåter OneUptime-appen för organisationen. Kortet säger sedan **Admin Consent Completed** och namnger organisationen, till exempel Contoso (contoso.onmicrosoft.com). Tills en arbetsyta är ansluten innehåller avsnittet **Arbetsyta** i menyerna Incidenter, Larm, Schemalagt underhåll, Monitorer och Jour **Anslut en arbetsyta**, som också leder hit.

### Anslut ditt konto

Klicka på **Connect with Microsoft Teams** och logga in med ditt arbetskonto. OneUptime läser organisationens team; **Visa team** visar dem.

### Lägg till OneUptime-appen i varje team (obligatoriskt)

Att ansluta ditt konto räcker inte i sig. Microsoft låter bara OneUptime-boten publicera i ett team som den har lagts till i, så gör så här för varje team som du vill ha aviseringar i:

- I Microsoft Teams klickar du på "..." bredvid **teamnamnet** (inte kanalnamnet).
- Välj **Manage team** > **Apps** > **More apps**, sök efter **OneUptime** och klicka på **Add**.

På OneUptime Cloud öppnar **Öppna Teams Store** appen i Microsoft Teams Store, där **Add to a team** gör samma sak. På en egenvärdad server installerar du i stället paketet från **Ladda ner app-manifest-zip**: bara det innehåller din servers bot. Om en testavisering säger att OneUptime-appen inte är installerad i teamet är det det här steget som hoppades över.

### Anslut alla andra

Varje person länkar sitt eget Microsoft Teams-konto under **Användarinställningar** > **Arbetsyta** > **Microsoft Teams** med **Connect my account with Microsoft Teams**, för att agera på incidenter och få direktmeddelanden som sig själv. Det avsnittet visas så snart projektet är anslutet till Microsoft Teams. Se [Be alla att ansluta](#be-alla-att-ansluta) för att få med ett helt team på en gång.

### Lägg till en aviseringsregel

Gå till **Incidenter** > **Arbetsyta** > **Microsoft Teams**. Avsnittet **Arbetsyta** visar bara de chattarbetsytor som ditt projekt har anslutit, så **Microsoft Teams** visas där så snart det är anslutet. Skapa en regel, till exempel en som publicerar i en Teams-kanal när en incident skapas, och klicka sedan på **Testa regel** på dess rad.
:::

> [!NOTE]
> Att installera OneUptime för dig själv, eller lägga till den i en chatt, är en annan installation och låter den inte publicera i ett teams kanaler. **Privata kanaler** kräver att appen läggs till i själva kanalen: öppna kanalen > "..." > **Manage channel** > **Apps** > **Add an app**. **Delade kanaler** kan inte ta emot aviseringar: Microsoft Teams stöder inte botar i delade kanaler.

## Be alla att ansluta

Ingen kan ansluta någon annans Microsoft Teams-konto, inte ens en administratör: var och en loggar in med sitt eget. För att få med ett helt team ber en **Projektägare** eller **Projektadministratör** alla på en gång på **Projektinställningar** > **Arbetsyta** > **Microsoft Teams**. Kortet **Members' Microsoft Teams accounts** visar hur många medlemmar som har anslutit. **Ask everyone to connect** låter OneUptime-boten skicka ett meddelande till varje medlem som inte har gjort det, med knappen **Connect Microsoft Teams account**, som ansluter personens konto med ett klick.

- **Vem som får ett meddelande.** Varje medlem i projektet som inte har anslutit sitt Microsoft Teams-konto och som är med i ett team där OneUptime-appen har lagts till; OneUptime hittar personen där via e-postadressen eller användarens huvudnamn (UPN). Den som har tillfrågats under de senaste 24 timmarna tillfrågas inte igen, så en ny förfrågan dagen efter påminner bara dem som fortfarande inte har anslutit.
- **Vad kortet säger.** Hur långt utskicket har kommit medan meddelandena skickas, och sedan vem som frågade och hur många medlemmar som fick ett meddelande. Medlemmar som OneUptime inte kunde hitta nämns på kortet: lägg till appen i deras team, eller låt dem själva ansluta under **Användarinställningar** > **Arbetsyta** > **Microsoft Teams**.
- **Vad knappen ansluter.** Microsoft Teams-kontot för den som trycker på den och loggar in, till personens eget OneUptime-konto. Ett meddelande som skickas vidare till någon annan ansluter ingenting till den medlem det skickades till.

## Aviseringsregler

En aviseringsregel anger vilka händelser som publiceras i Microsoft Teams, och var. Varje produkt har sina egna regler, under **Arbetsyta** > **Microsoft Teams** i sin meny:

| Produkt | Flikar på produktens **Microsoft Teams**-sida |
| --- | --- |
| **Incidenter** | **Incidenter**, **Incidentepisoder**, **Sammanfattning** |
| **Larm** | **Larm**, **Larmepisoder**, **Sammanfattning** |
| **Schemalagt underhåll** | En lista med regler |
| **Monitorer** | En lista med regler |
| **Jour** | En lista med regler |
| **SLOs** | En lista med regler |

Att skapa en regel går igenom upp till fem steg:

| Steg | Vad du anger |
| --- | --- |
| **Grundläggande** | **Regelnamn** och **Regelbeskrivning**. |
| **Villkor** | Vilka händelser regeln gäller, till exempel efter allvarlighetsgrad, tillstånd, etikett, monitor eller ord i titeln. De kontrolleras när en händelse skapas och igen vid varje uppdatering som OneUptime publicerar om den, så en regel för bekräftade incidenter verkar när en incident bekräftas. En ny regel gäller varje händelse, till exempel **Alla incidenter**. För att snäva in den väljer du **Endast incidenter som uppfyller villkoren** och lägger till villkoren. Med två eller fler anger **Matchningsvillkor** om alla måste matcha, eller om det räcker med ett. |
| **Mål** | Var den publicerar: en befintlig kanal i ett team som du väljer, de chattar som du väljer, en kanal för varje incident (eller larm, episod, händelse, monitor eller jourpolicy) som skapas i ett team som du väljer, eller flera av dessa tillsammans. Under steget säger **Vad regeln gör** det i meningar, som regelns kort. |
| **Uppdateringar** | Endast incidenter, larm, episoder, underhållshändelser, jourpolicyer och säkerhetsärenden: vilka uppdateringar regeln publicerar efter postens första meddelande. **Alla uppdateringar** publicerar alla, och en ny regel börjar med det, utom en jourpolicys. **Bara viktiga uppdateringar** publicerar dem som betyder mest, som steget listar för varje slags post: för en incident att den löses eller öppnas igen, ändringar av allvarlighetsgrad, offentliga anteckningar och efteranalysen; för en jourpolicy vem som har jour nu och när ingen har det, som en ny regel för en jourpolicy börjar med; för ett säkerhetsärende nya ärenden och höjda prioriteter, väntande godkännanden, svarsmål och ärenden som OneUptime AI lämnar över till personer. Med **Välj uppdateringar** bockar du för dem en i taget, bland dem en incidents eller ett larms ändringar i anpassade fält och påminnelserna om att en post fortfarande är öppen. Vad du än väljer publicerar regeln postens första meddelande, och ett videosamtal när ett startar. Ett säkerhetsärende har inget första meddelande: dess regel publicerar bara de meddelanden den väljer. Se [Jourmeddelanden](#jourmeddelanden). |
| **Video Call** | Endast incidenter och larm: starta ett samtal för var och en. Se [Videosamtal](/docs/workspace-connections/video-calls). |

Varje villkor läses som en mening: fältet, hur det jämförs och värdet. Värden att välja kommer från projektets egna listor, som dess tillstånd, allvarlighetsgrader, etiketter och monitorer. En regel för jourpolicyer väljer sina policyer under **Jourpolicy**, som fortsätter att matcha en policy efter att den har bytt namn, medan **Namn på jourpolicy** matchar ord i en policys namn. Varje sorts händelse som har ägare har ett ägarvillkor, som **Ägare av incident**: välj personer och team, så matchar det de personer och team som är registrerade som händelsens ägare. Att vara med i ett team som äger händelsen räknas inte. En ny incident, ett nytt larm, en ny episod, underhållshändelse, monitor eller jourpolicy matchas på de ägare och etiketter som den skapas med, oavsett vem som lägger till dem — dess formulär, dess ägar- och etikettregler, personen som skapade den, dess monitor eller grupperingsregeln som öppnade den — så att skapandemeddelandet når de kanaler som en sådan regel anger, och det som sägs om den under tiden kommer efter det meddelandet. En ägare som läggs till senare får regeln att matcha från den uppdateringen, och en regel som skapar kanaler skapar kanalen då. Ett arkiverat värde, som en allvarlighetsgrad eller en jourpolicy, erbjuds inte för ett nytt villkor. En regel som redan har ett behåller det, märkt **Arkiverad**, och matchar fortfarande de händelser som har det. Ett värde som projektet inte längre har, till exempel en borttagen allvarlighetsgrad eller policy eller en person som har slutat, stannar kvar i villkoret: regelns kort och dess steg **Villkor** visar **Inte längre i det här projektet**, och du kan ta bort det där. Under ett villkor **Namn på jourpolicy** visar steget vilka policyer orden matchar nu, och **Använd ”Jourpolicy” i stället** gör om det till ett villkor **Jourpolicy** med de policyerna, som fortsätter att matcha dem efter att de har bytt namn.

Ett SLO:s regel publicerar ändringarna i dess felbudgetpolicy: när SLO:et går in i en nivå, återhämtar sig till en mindre allvarlig nivå eller lämnar alla nivåer, och när dess distributioner fryses eller tillåts igen. Den publicerar bara i befintliga kanaler och chattar, eftersom ett SLO inte får någon egen kanal. Se [Publicera i Slack, Microsoft Teams, Mattermost och Matrix](/docs/slo/error-budget-policy#publicera-i-slack-microsoft-teams-mattermost-och-matrix).

En kanal som regeln skapar får namn efter sin post: incident INC-42 får `inc-42`, larm ALT-7 får `alt-7`, och i ett projekt utan nummerprefix får incident 42 `incident-42`. Text i **Prefix för kanalnamn** hamnar framför, så `prod-` ger `prod-inc-42`, och formuläret visar namnet medan du skriver. För en underhållshändelse ersätter prefixet dess nummerprefix: SM-5 får `sm-5`, och `maint-` ger `maint-5`. OneUptime behåller bokstäver, siffror, mellanslag, `-` och `_`, upp till de 50 tecken som Microsoft Teams tar emot. Har teamet redan en kanal med det namnet, till exempel ett annat projekts eller en som raderats de senaste 30 dagarna, lägger OneUptime till `-2`, `-3` och så vidare.

En regel skapar sin kanal första gången en händelse matchar den: när händelsen skapas, eller senare, när en uppdatering får den att matcha medan den fortfarande är öppen. En regel för bekräftade incidenter skapar kanalen när incidenten bekräftas. Microsoft Teams visar ett teams kanaler för alla i teamet, så OneUptime lägger inte till någon i en kanal en och en: alla i det team du väljer kan öppna den, som regelformuläret säger under **Vem som går med i kanalen**. En privat incident, ett privat larm eller en privat episod får en privat kanal, som bara dess medlemmar ser; lägg till personer i Microsoft Teams.

För att ta med dem som har jour väljer du deras jourscheman under **Nämn dem som har jour**. När kanalen skapas publicerar OneUptime, direkt efter postens första meddelande, ett meddelande i den som med @ nämner dem som har jour i de schemana, så att Microsoft Teams aviserar dem. Ingen larmas. OneUptime hittar varje person i teamet via det Microsoft Teams-konto som personen har anslutit till OneUptime, eller annars via personens e-postadress. Den som inte är med i teamet kan inte öppna dess kanaler och nämns därför i stället i meddelandet, med skälet. En privat kanal kan bara öppnas av dess medlemmar, så lägg till de jourhavande i kanalen i Microsoft Teams.

Varje senare uppdatering av posten — en tillståndsändring, en anteckning, en ny ägare — publiceras i dess kanaler, och i de befintliga kanaler och chattar som dess regler anger så länge deras villkor stämmer, när en regel som publicerar där väljer den i sitt steg **Uppdateringar**. Undantaget är larm och incidenter som deras episod flyttar, och larm som incidenten de är kopplade till flyttar: tillståndsändringen publiceras bara i deras egen kanal, om de har en, och episoden eller incidenten säger i ett meddelande hur många som flyttades. En kanal som dina regler publicerar i och som hör om dem men inte om episoden eller incidenten får veta om dem en gång, i ett meddelande som nämner dem. OneUptime kan inte arkivera en Microsoft Teams-kanal, så en regels kanal finns kvar när dess post är avslutad; arkivera eller ta bort den i Microsoft Teams.

En incident, ett larm, en episod eller en underhållshändelse med en egen kanal har **Öppna i Microsoft Teams** i sidhuvudet på sin sida i OneUptime, bredvid tillståndsknapparna. Den öppnar kanalen i en ny flik, i Microsoft Teams-appen eller i webbläsaren. En post med två egna kanaler listar båda under knappen. En post med kanaler i både Slack och Microsoft Teams har i stället en knapp, **Öppna kanal**, som listar alla. De befintliga kanaler och chattar som dina regler publicerar i erbjuds inte.

Postens sida har också kortet **Microsoft Teams-kanal**, som säger vem som kan öppna kanalen: alla i teamet eller, för en privat kanal, dess medlemmar, som dess ägare lägger till i Microsoft Teams. OneUptime ändrar inte vem som är med i en Microsoft Teams-kanal. För en Slack-kanal visar kortet vem som är med i den och lägger till personer: se [Vem som är i en posts kanal](/docs/workspace-connections/slack#vem-som-är-i-en-posts-kanal).

Kanaler och chattar förblir läsbara: varje händelse publiceras en gång, och postens första tillstånd står i kortet som annonserar posten, inte i ett eget kort. En körning av en jourpolicy är ett enda kort som redigeras allteftersom körningen eskalerar: vem som larmades, hur ofta och hur, vem som inte larmades och varför, och vem som bekräftade. Ett nytt kort publiceras bara när någon måste agera: en eskaleringsregel nådde ingen, eller körningen tog slut utan att någon bekräftade. Att postens ägare eller statussidans prenumeranter meddelades står kvar i dess flöde i OneUptime.

Kortet som annonserar en incident, ett larm, en episod eller en underhållshändelse säger också, ovanför sina knappar, vem som är på den: vem som äger den och, för en incident, vem som har vilken incidentroll, larmen som är länkade till den och incidentregeln för larm som deklarerade den. Kortet redigeras när något av det ändras. Det som posten börjar med står där, inte igen i egna kort: en incident som deklarerats från ett larm, med en ägarregel och en Incident Commander, är ett enda kort i sin kanal eller chatt, inte ett var för larmet, ägarna och rollen. En roll, en ägare eller ett larm som kommer senare publiceras som en uppdatering. Postens feed i OneUptime har en rad för var och en.

Kortet som annonserar en post har med hela dess beskrivning. För att hålla långa beskrivningar utanför en kanal eller chatt väljer du **De första raderna** eller **Ingen beskrivning** under **Beskrivning i meddelanden** i regeln: se [Beskrivningar i meddelanden](/docs/workspace-connections/slack#beskrivningar-i-meddelanden).

**Projektinställningar** > **Arbetsyta** > **Microsoft Teams** visar de kanaler som OneUptime ser i dina team, och de chattar som den har lagts till i, med **Skicka test** bredvid var och en. En chatt visas så snart OneUptime-appen har lagts till i den i Microsoft Teams; **Refresh Chats** hämtar nya chattar och deras aktuella namn.

En aviseringsregel kan tillhöra team. **Ansvariga team** under **Fler fält** förbehåller den de team du väljer: bara deras medlemmar och Projektadministratörer kan redigera eller ta bort den, och alla andra som ser reglerna ser den skrivskyddad. Se [Regler som tillhör team](/docs/permissions/index#regler-som-tillhör-team).

### Jourmeddelanden

Vid varje överlämning får en jourpolicys kanaler och chattar veta vem som har jour, på en rad:

> 📞 @Ana Lee is now on call for Payments until Sat, Nov 14, 2026 at 5:50 PM, then @Bob Diaz.

Payments länkar till policyn i OneUptime. En person nämns med sitt Microsoft Teams-namn när hen har kopplat sitt Microsoft Teams-konto till OneUptime, och med sitt namn i OneUptime fram till dess, i varje jourmeddelande. Någon som är inbjuden men ännu inte har gått med i projektet nämns med namnet som skrevs med inbjudan, aldrig med sin e-postadress. Någon utan namn i OneUptime nämns med den del av sin e-postadress som står före @. Tider visas i varje läsares egen tidszon. Steget **Uppdateringar** i en regel väljer vilka jourmeddelanden den publicerar, som i Slack, och en ny regel börjar med vem som har jour nu och när ingen har det: se [Jourmeddelanden](/docs/workspace-connections/slack#jourmeddelanden). Med **Nämn personen som går på jour** påslaget nämner meddelandet personen, så att Microsoft Teams aviserar hen, när hen har kopplat sitt Microsoft Teams-konto.

## Testa en regel

**Testa regel** på en regels rad publicerar ett testmeddelande för den regeln i de kanaler den anger, så att du ser att det kommer fram. **Testavisering skickad** säger var du ska titta när testet gick ut, och **Testet misslyckades** säger varför när det inte gjorde det. Om regeln skapar en kanal för varje händelse skapar testet också en riktig, i regelns team, namngiven med regelns prefix och fem slumpmässiga bokstäver, till exempel `prod-abcde`, som alla i teamet kan se: dialogrutan säger det innan testet körs. Kanalen finns kvar efter testet; ta bort den i Microsoft Teams när du är klar.

Precis som **Skicka test** bredvid en kanal i **Projektinställningar** > **Arbetsyta** > **Microsoft Teams** kräver den behörighet att skapa aviseringsregler: **Projektägare**, **Projektadministratör**, **Projektmedlem**, **Inställningsadministratör**, **Inställningsmedlem**, eller **Create Workspace Notification Rule** och **Read Workspace Notification Rule** i en anpassad roll. För den som bara får se reglerna, som en **Tittare**, är **Testa regel** låst, och dess verktygstips anger vad som krävs; API:et avvisar personens test med "You do not have permission to send test notifications in this project." På OneUptime Cloud kräver det **Growth**-planen att testa en regel, precis som att lägga till en.

På OneUptime Cloud kräver **Skicka test** bredvid en kanal eller en chatt också **Growth**-planen, eftersom att publicera i en kanal är vad regler och sammanfattningar gör. **Skicka test nu** på en sammanfattning kräver behörighet att skapa sammanfattningar (**Create Workspace Notification Summary** och **Read Workspace Notification Summary** i en anpassad roll) och, på OneUptime Cloud, **Growth**-planen; för alla andra är den låst, och dess verktygstips anger vad som krävs. En MCP-klient som är ansluten med skrivskyddad åtkomst kan inte skicka något test.

## Sammanfattningar

Fliken **Sammanfattning** i **Incidenter** > **Arbetsyta** > **Microsoft Teams** (och i **Larm**) publicerar en återkommande sammanställning i de kanaler du anger: hur många incidenter eller larm det var, hur snabbt de bekräftades och löstes, och en lista med länkar. En privat incident, ett privat larm eller en privat episod räknas med som alla andra, men listan visar bara numret med länken, som i `INC-7 (private incident)`: det är inte alla i kanalen som får öppna den. En ny sammanfattning skickas varje vecka och täcker de senaste 7 dagarna. Lämna **Skicka första rapporten kl.** tomt, så skickas den första kl. 09:00 i början av nästa vecka, dag eller månad; formuläret anger när.

En sammanfattning skickas enligt klockan i sin **Tidszon**, som utgår från din. Den behåller sin tid på dagen där hela året: en som är inställd på 09:00 i Berlin skickas fortfarande kl. 09:00 i Berlin efter övergången till sommartid, och datumen i dess meddelande är också Berlins. Via API:et skickar du `timezone` som ett IANA-tidszonsnamn, som `Europe/Berlin`. En sammanfattning som skapas utan tidszon tar tidszonen från profilen för den som skapade den, eller UTC när en API-nyckel skapar den.

Formuläret för en sammanfattning har fyra steg: **Grundläggande information** (namnet, kanalerna och deras **Team**), **Schema**, **Innehåll** (**Vad som ska inkluderas**) och **Filter** (vilka incidenter eller larm den räknar).

**Team** listar teamen i din Microsoft Teams-anslutning och visas när det finns fler än ett; med ett team publicerar sammanfattningen i det. En sammanfattning som sparats med ett inskrivet teamnamn behåller det, visat som det skrevs, tills du väljer ett team. När teamen inte kan listas ber formuläret om **Teamnamn** som text, jämfört med teamets namn oavsett versaler och gemener; ett namn som två team delar avvisas.

**Skicka test nu** på en sammanfattnings rad publicerar den direkt. **Sammanfattning skickad** säger att varje kanal fick den; **Testet misslyckades** säger hur många kanaler som inte gjorde det, och listar var och en under sin orsak, till exempel en kanal som inte hittades. Kanalerna som fick testet behåller det. Varje kanals resultat, av ett test eller ett schemalagt utskick, är en rad på fliken **Arbetsyta** under **Projektinställningar** > **Aviseringar** > **Aviseringsloggar**: **Framgång**, eller **Fel** med varför under **Orsak**. **Senast skickad** flyttas bara när minst en kanal fick sammanfattningen.

## Aviseringsregler under Growth-planen

På OneUptime Cloud ingår aviseringsregler och sammanfattningar i **Growth**-planen och uppåt. Ett projekt under den behåller de regler och sammanfattningar det redan har, och de fortsätter att publicera i Microsoft Teams. Därför visar varje produkts **Microsoft Teams**-sida (Incidenter, Larm, Schemalagt underhåll, Jour, Monitorer) planmeddelandet med dem listade nedanför (**Aviseringsregler som fortfarande är konfigurerade**, **Sammanfattningar som fortfarande är konfigurerade**): ta bort en regel, eller stäng av eller ta bort en sammanfattning. Att lägga till eller ändra regler och sammanfattningar kräver **Growth**.

## Bli larmad i Microsoft Teams

För att bli larmad via direktmeddelande när du har jour lägger du till Microsoft Teams som en av dina aviseringsmetoder:

:::steps
1. Anslut ditt eget Microsoft Teams-konto (se [Anslut Microsoft Teams](#anslut-microsoft-teams)).
2. Gå till **Användarinställningar** > **Aviseringsmetoder**, öppna fliken **Arbetsyteappar** och klicka på **Lägg till Microsoft Teams-konto**.
3. Klicka på **Skicka testmeddelande** på dess rad. Meddelandet kommer i dina chattar i Microsoft Teams.
:::

Att lägga till den lägger in den i dina jourregler direkt, så larm når dig i Microsoft Teams från och med då. Ändra vilka larm den får under **Användarinställningar** > **Så når man mig**.

## Spara meddelanden som anteckningar

Reagera på ett meddelande, eller ett svar, i den kanal som OneUptime skapade för en incident, ett larm, en episod eller en underhållshändelse, så sparar OneUptime det som en anteckning på den posten. Den fångar upp reaktionen inom en minut och bekräftar med ett svar i tråden:

| Reaktion | Sparas som |
| --- | --- |
| 📌 eller 📍 | En privat anteckning, som bara de som kan se posten kan läsa |
| 📣 eller 📢 | En offentlig anteckning, som visas på statussidan. Endast incidenter och underhållshändelser. På en privat incident en privat anteckning, och bekräftelsen säger varför. När projektets offentliga anteckningar kräver godkännande visas den först när den har godkänts, och bekräftelsen säger vem den väntar på: se [Godkännande av offentliga anteckningar](/docs/incidents/notes-owners-and-feed#godkännande-av-offentliga-anteckningar). |

Anteckningen behåller meddelandet så som Microsoft Teams visade det: formateringen, länkarna och koden, personerna det nämner, med namn, och filerna och bilderna som länkar till dem. En offentlig anteckning utelämnar filerna och bilderna, eftersom de bara öppnas för ditt team.

Det är orden från den som skrev meddelandet: personens OneUptime-namn när personens Microsoft Teams-konto är anslutet, annars namnet Teams visar. En privat anteckning placeras i tidslinjen där meddelandet skickades, hur långt efteråt den än sparas. En offentlig anteckning placeras när den sparas, alltså när statussidan visar den. Tidslinjen säger vem som sparade den. Anteckningen skickas inte tillbaka till kanalen, där meddelandet redan finns.

Anteckningen sparas som dig, med dina behörigheter, och OneUptime-appen måste finnas i teamet. Om ditt Microsoft Teams-konto inte är anslutet än ber OneUptime dig ansluta det, i ett svar som nämner dig, med en knapp som sparar meddelandet så snart du har gjort det.

## Prata med OneUptime-boten

Skriv till boten i en personlig chatt, eller nämn OneUptime med @ i en kanal eller en gruppchatt: där svarar den bara när den nämns.

| Meddelande | Vad boten gör |
| --- | --- |
| `help` | Visar vad den kan göra. |
| `incident [title or number]` | Öppnar incidentformuläret med titeln ifylld. En incidents nummer, som `42` eller `INC-42`, visar i stället den incidenten: se [Hantera en incident från Microsoft Teams](#hantera-en-incident-från-microsoft-teams). |
| `maintenance [title]` | Öppnar formuläret för schemalagt underhåll med titeln ifylld. |
| `oncall` | Visar vem som har jour just nu i varje jourschema du kan se, till när, och vem som är nästa. |
| `page [who] [message]` | Larmar personerna du nämner med @ om ditt meddelande, eller skickar ett kort där du väljer vem som ska larmas. Se [Larma någon från Microsoft Teams](#larma-någon-från-microsoft-teams). |
| `ask [question]`, eller vilken fråga som helst på vanligt språk | OneUptime AI svarar om dina loggar, traces, mätvärden, incidenter och monitorer, till exempel "vilka monitorer är nere just nu?". Svar läser bara: ber du om en ändring säger den hur du gör den här, till exempel med `incident` eller knapparna på OneUptimes kort, eller länkar till Fråga AI för allt annat. I en incidents eller ett larms egen kanal svarar den om den incidenten eller det larmet. Den kan också läsa med ditt projekts [externa MCP-servrar](/docs/ai/external-mcp-servers#i-slack-och-microsoft-teams), bara med deras verktyg som läser. |
| `show active incidents`, `show active alerts` | Visar det som är öppet nu. |
| `show scheduled maintenance`, `show ongoing maintenance` | Visar kommande, eller pågående, underhållshändelser. |

Förutom `show`-listorna är detta orden som följer efter `/oneuptime` i Slack; `create incident` och `create maintenance` fungerar fortfarande också. Att fråga OneUptime AI kräver att ditt eget Microsoft Teams-konto är anslutet och att AI är påslaget för projektet. Om ditt konto inte är anslutet ber boten dig en gång i varje tråd eller chatt att ansluta det, med knappen **Connect Microsoft Teams account**. Se [Fråga AI](/docs/ai/ask-ai).

## Din startsida i Microsoft Teams

Skriv `home` till OneUptime-boten, så svarar den med din startsida: ett kort med det som händer i projektet, så som du får se det.

- **Din jour.** Jourschemana du har jour i just nu, och till när, eller annars ditt nästa pass.
- **Det som är öppet.** De senaste öppna incidenterna och larmen du får läsa, var och en med en länk till sin sida i OneUptime.
- **Knapparna.** **Declare incident** och **Page someone** svarar som `incident` och `page`, **Who's on call** som `oncall`, och **Refresh** läser om kortet, på samma plats.

När du lägger till OneUptime-appen för dig själv skickar boten din startsida direkt. Startsidan och `show`-listorna läser som du, så de behöver ditt eget anslutna Microsoft Teams-konto: tills det är anslutet svarar boten med knappen **Connect Microsoft Teams account**. **Öppna OneUptime i Microsoft Teams** under **Användarinställningar** > **Arbetsyta** > **Microsoft Teams** öppnar appen i Teams.

I en Microsoft 365-organisation som är ansluten till mer än ett projekt visar startsidan ett projekt i taget. Är ditt Microsoft Teams-konto anslutet i två eller fler av dem visar `home` och välkomstmeddelandet ett utan att fråga vilket: projektet du senast bytte till, så länge du fortfarande är medlem där, annars det av dina projekt som anslöts till Microsoft Teams först. Under dess namn väljer du ett annat av dina projekt i listan **Switch project** och trycker på **Switch**, eller, när du har ett annat, trycker du på knappen som nämner det: kortet ritas om för det projektet, och din startsida öppnas på det från och med då.

När appen läggs till i ett team säger boten hej där: hur man ställer en fråga till den, och var man lägger till en aviseringsregel som publicerar i teamets kanaler.

## Skapa incidenter och underhåll från Microsoft Teams

Att skriva `incident` eller `maintenance` till OneUptime-boten öppnar ett formulär för den person som skrev det, i en personlig chatt, en kanal eller en gruppchatt. Det fylls i som den personen: som det OneUptime-konto som personens Microsoft Teams-konto är anslutet till (se [Anslut Microsoft Teams](#anslut-microsoft-teams)), med det kontots behörigheter i projektet. Den som inte har sitt konto anslutet, eller vars OneUptime-konto inte längre är medlem i projektet, får veta vad som ska göras i ett svar som nämner personen, i stället för formuläret.

- **Vem som får använda dem.** De som får deklarera en incident eller skapa en underhållshändelse i OneUptime: **Projektägare**, **Projektadministratör**, **Projektmedlem**, **Incidentadministratör** och **Incidentmedlem** för en incident (**Create Incident** i en anpassad roll), och **Underhållsadministratör** och **Underhållsmedlem** för en händelse (**Create Scheduled Maintenance**). Alla andra får veta det, och får inget formulär.
- **Vad ett formulär erbjuder.** Varje lista — allvarlighetsgrader, monitorer, monitorstatusar, jourpolicyer och etiketter — innehåller det som personen som bad om det får läsa, precis som samma lista i OneUptime, och kortets "not shown"-noteringar räknar bara dessa: med en roll som är begränsad till vissa etiketter, de monitorer och jourpolicyer som har de etiketterna. En lista som personen inte får läsa alls utelämnas. Arkiverade jourpolicyer erbjuds aldrig.
- **Vad incidenten handlar om.** På incidentkortet söker **Affected Resources** bland projektets värdar, nätverksenheter, kluster, databaser, molnresurser och tjänster medan någon skriver, bland dem den personen får läsa, och kopplar de valda till incidenten: OneUptime AI undersöker och åtgärdar det som en incident är kopplad till (se [Vilka incidenter ett klusters åtgärder gäller](/docs/ai/ai-sre#vilka-incidenter-ett-klusters-åtgärder-gäller)). Kortet utelämnar fältet när personen som bad om det inte får läsa någon av dem, eller när projektet inte har några. Monitorer kopplas bara när någon väljer dem i kortets lista över monitorer, som den listan också säger: en monitor som kopplas till en incident som en person deklarerar pausar sina kontroller tills incidenten är löst, om den inte är inställd på att fortsätta övervakas under incidenter (se [Övervakning medan en incident är öppen](/docs/incidents/declaring-incidents#övervakning-medan-en-incident-är-öppen)). Botens bekräftelse nämner incidenten med dess nummer, länkar till den och nämner vad den är kopplad till. En vald resurs som inte längre kan kopplas (borttagen, arkiverad eller inte längre en som personen som skickar kortet får se) utelämnas, och boten berättar det för den personen i ett svar som nämner personen.
- **I ett larms egen kanal.** Skrivet i den kanal som OneUptime skapade för ett larm öppnar `incident`, så länge larmet är öppet, ett kort som säger att incidenten deklareras från det larmet, och som börjar med larmets titel och de resurser det är kopplat till som personen som bad om kortet får se. Incidenten kopplas till larmet, precis som en incident som deklareras från larmets sida, larmets ägare blir även dess ägare, och incidenten för ett privat larm är också privat. När personen som skickar kortet inte får koppla larm till incidenter deklareras incidenten utan kopplingen, och boten berättar varför.
- **Statussidans prenumeranter.** Incidentkortet frågar **Notify Status Page Subscribers**, direkt efter sina monitorer, på eller av, som ditt projekt låter rutan börja i OneUptime (se [Aviseringar till prenumeranter](/docs/incidents/settings#aviseringar-till-prenumeranter)), och incidenten deklareras som reglaget lämnas. Det frågas inte för ett privat larms incident, som ingen statussida visar. Botens bekräftelse säger om statussidans prenumeranter meddelas, med statussidorna vid namn (en som personen som skickar kortet inte får läsa räknas, men nämns aldrig), eller varför inte: reglaget var av, incidenten är privat eller har inga monitorer, ingen statussida visar dess monitorer, eller de sidorna har inga prenumeranter än. Var reglaget av säger den också hur man berättar för dem senare.
- **I vilket tillstånd incidenten börjar.** En incident som deklareras från kortet är deklarerad för hand, precis som en som deklareras i OneUptime. I ett projekt som låter incidenter som deklareras för hand börja som bekräftade börjar den som bekräftad när ingen jourpolicy är vald, så den larmar ingen: kortet säger det under sina jourpolicyer, och botens bekräftelse säger att den var bekräftad redan när den deklarerades. Välj en policy så larmas dess personer. Se [Incidenter som deklareras för hand](/docs/incidents/states-and-severities#incidenter-som-deklareras-för-hand).
- **Vad ett formulär får ange.** I en kanal eller en gruppchatt får alla som är där skicka formuläret, och det skickas som den som gör det, med personens egna behörigheter. Incidenten eller händelsen skapas med de behörigheterna och tillskrivs den personen. En monitor, jourpolicy, etikett, allvarlighetsgrad eller status som personen inte får läsa, eller en från ett annat projekt, avvisas som en som projektet inte har, och inget skapas: boten svarar "One of the values you picked ... is not available in this project any more. Please pick it again."

**Execute On-Call Policy** på en incident, ett larm eller en episod fungerar på samma sätt: den kräver behörighet att köra en jourpolicy (**Projektägare**, **Projektadministratör**, **Projektmedlem**, **Jouradministratör** och **Jourmedlem**, eller **Execute On-Call Policies** i en anpassad roll) och att läsa den incidenten, det larmet eller den episoden, och den erbjuder de aktiva jourpolicyer som personen får läsa, så att en eller flera kan väljas. Varje vald policy larmar sina personer tills någon av dem svarar eller incidenten, larmet eller episoden är löst, även när någon redan har bekräftat den, och kortet säger det under sin lista. Om en inte kan starta startar de andra ändå, och svaret nämner den och varför. Att visa en monitor eller en jourpolicy från ett kort läser den också som den person som tryckte på knappen.

## Larma någon från Microsoft Teams

I en kanal eller en gruppchatt larmar `@OneUptime page @Nawaz Dhandala The checkout API is throwing 500s` Nawaz direkt. Han får ett telefonsamtal, ett sms, en pushnotis eller ett mejl, så som hans ”Så når man mig” säger, och vart och ett berättar för honom vem som larmade honom, genom vilket team eller schema, och ditt meddelande. Var du skickar kommandot avgör vad larmningen gäller:

- **I en incidents eller ett larms egen kanal**, den som OneUptime skapade för den, gäller larmningen den incidenten eller det larmet, och inget nytt skapas. Ett meddelande är valfritt där: `@OneUptime page @Nawaz Dhandala` räcker. Personerna du larmar larmas tills någon av dem svarar, från larmningen eller genom att bekräfta incidenten eller larmet; bekräftar någon annan stoppas inte larmningen, men löses den stoppas den.
- **Överallt annars**, till exempel i en annan kanal, en gruppchatt, en personlig chatt med boten eller kanalen för en löst incident eller ett löst larm, skapar OneUptime ett larm med ditt meddelande som rubrik och larmar tills någon bekräftar larmet. Kortet säger det, och larmningen som visas i konversationen nämner larmet.
- **Vem som larmas direkt.** Personerna du nämner med @, och de som har jour i de scheman som en tagg du nämner med @ följer (se [Jourtaggar](#jourtaggar)), när ett meddelande följer efter dem, eller utan meddelande i en incidents eller ett larms egen kanal. OneUptime känner igen en person på det OneUptime-konto som personens Microsoft Teams-konto är anslutet till, eller annars på personens e-postadress i Microsoft Teams. Ingen utanför projektet larmas.
- **Allt annat får ett kort.** Utan någon nämnd med @, som i en personlig chatt med boten, utan meddelande där larmningen behöver ett, med en tagg som inte följer något jourschema du kan se, eller med en person som OneUptime inte känner igen, svarar boten med kortet **Page someone**, med det du skrev ifyllt, och säger vem den inte kunde välja. I en incidents eller ett larms egen kanal öppnas kortet med den incidenten eller det larmet. Välj personer, ett team, ett jourschema, som larmar den som har jour i det just nu, eller en jourpolicy, som larmar genom sina eskaleringsregler, och skicka kortet. Alla i konversationen får skicka kortet, som sig själva. När det har larmat tas kortet bort, så att ingen larmar med det två gånger.
- **Var det syns.** Konversationen visar larmningen som ett enda kort som hålls uppdaterat: vem som larmades och hur, varje team med sitt namn och sina personer efter, ditt meddelande, och vem som bekräftade. Där boten inte kan posta det, säger dess svar vem som larmades, med en länk till incidenten eller larmet.
- **Vem som får larma.** I en incidents eller ett larms egen kanal alla som får köra en jourpolicy (**Projektägare**, **Projektadministratör**, **Projektmedlem**, **Jouradministratör** och **Jourmedlem**, eller **Execute On-Call Policies** i en anpassad roll) och läsa den incidenten eller det larmet. Överallt annars skapar larmningen ett larm, så den kräver också behörighet att skapa ett: **Projektägare**, **Projektadministratör** och **Projektmedlem**, eller **Jourmedlem** tillsammans med **Larmmedlem** (**Execute On-Call Policies** och **Create Alert** i en anpassad roll). Att larma personer, ett team eller ett schema direkt, utan en jourpolicy bakom larmningen, kräver också åtkomst till alla projektets jourpolicyer. Alla andra får veta det i ett svar, och ingen larmas. På OneUptime Cloud kräver larmning Growth-planen: under den säger OneUptime vilken plan som krävs, och ingen larmas.

För att hålla personer informerade medan andra hanterar det larmar du dem som observatörer. Skriv `as observers` efter vem du larmar i en incidents eller ett larms egen kanal, som i `@OneUptime page @Oversight as observers Team Y is on it`, eller välj **Observers: keep them informed** under **Page them as** på kortet. Deras larmning säger att de är observatörer, och bekräftar de den säger det bara att de har sett den: incidenten eller larmet bekräftas inte, ingen annans larmning stoppas, och där larmningen visas står det att de larmas som observatörer. En larmning om något nytt behöver någon som hanterar det, så överallt annars avvisas `as observers`, och ingen larmas.

## Jourtaggar

Håll en tagg i Microsoft Teams, till exempel `@Payments on-call`, lika med dem som har jour i ett eller flera jourscheman, så att alla i dess team kan nämna den med @ för att nå dem. OneUptime ändrar taggens medlemmar vid varje överlämning och åsidosättning, och kontrollerar den var 15:e minut.

:::steps
### Anslut en tagg till ett schema

Öppna schemat under **Jour** > **Jourscheman**. Klicka på **Anslut tagg** i dess kort **Taggar i Microsoft Teams**, välj teamet och namnge taggen: teamets tagg med det namnet, eller en ny som OneUptime skapar. Medlemmarna ersätts direkt med dem som har jour.

### Anslut den även till det sekundära schemat

För en tagg med både den primära och den sekundära jouren ansluter du samma tagg på det sekundära schemats sida. En tagg kan följa hur många scheman som helst.
:::

- **Vad kortet visar.** Vem som är i varje tagg nu, dess team, de andra scheman den följer, och om den är **Uppdaterad**. En tagg innehåller bara personer i sitt eget team: den som har jour men inte är med i teamet nämns, med skälet.
- **Ingen har jour.** OneUptime tar bort alla från taggen tills någon har jour. En ny tagg behöver någon från teamet som har jour, eftersom Microsoft Teams inte skapar taggar utan medlemmar.
- **Larma taggen.** `@OneUptime page @Payments on-call The checkout API is down` larmar dem som har jour i de scheman taggen följer. Se [Larma någon från Microsoft Teams](#larma-någon-från-microsoft-teams).
- **Vad Microsoft 365 kräver.** Att ändra taggar kräver appens behörighet `TeamworkTag.ReadWrite.All`, som en Microsoft 365-administratör beviljar med **Bevilja administratörssamtycke** under **Projektinställningar** > **Arbetsyta** > **Microsoft Teams**. Om din organisation gav samtycke innan OneUptime kunde hålla taggar uppdaterade, ger du det igen en gång.
- **Vem som får ansluta en.** De roller som får redigera scheman: **Projektägare**, **Projektadministratör**, **Projektmedlem**, **Jouradministratör** och **Jourmedlem**, eller **Edit On-Call Schedule** i en anpassad roll. På OneUptime Cloud kräver det abonnemanget **Growth** att ansluta en.
- **Koppla från.** OneUptime slutar ändra taggen. Taggen och dess medlemmar stannar i Microsoft Teams som de är.

## Hantera en incident från Microsoft Teams

En incidents kort har fyra knappar, **Acknowledge Incident**, **Resolve Incident**, **Add Note** och **View Incident**, och resten i dess meny, knappen med tre punkter:

| Menyval | Vad det gör |
| --- | --- |
| **Change Severity** | Anger incidentens allvarlighetsgrad. |
| **Change Incident State** | Flyttar incidenten till ett senare tillstånd. |
| **Assign Role** | Ger någon en roll i incidenten, som **Incident Commander**. En roll för en person går över till den personen. |
| **Page Someone** | Larmar personer, ett team, den som har jour i ett schema just nu, eller en jourpolicy om incidenten, med ett valfritt meddelande. Alla som den larmar, även personerna i en policy, larmas tills någon av dem svarar eller incidenten är löst. |
| **Edit Custom Fields** | Anger incidentens anpassade fält, vart och ett ifyllt med det incidenten har. Ett fält som lämnas tomt rensas. |

`incident 42`, skrivet till boten, svarar med incident 42, de här knapparna och dess meny. Skriv numret som OneUptime visar det: `42`, `#42` eller `INC-42`. I en incidents egen kanal visar `incident` ensamt den incidenten.

- **Vem som får använda dem.** De som får göra samma ändring i OneUptime, som i Slack: se [Hantera en incident från Slack](/docs/workspace-connections/slack#hantera-en-incident-från-slack). Varje val svarar med ett kort, ifyllt så som personen som tryckte på det får se incidenten. Alla i konversationen får skicka kortet, som sig själva, med sina egna behörigheter.
- **Vad som händer.** Ändringen görs som personen som skickade kortet, som i OneUptime, och incidentens feed säger vad som ändrades. Boten säger det i ett svar som nämner personen, och tar bort kortet, så att ingen skickar det två gånger. **Page Someone** säger vem som larmades, eller varför ingen gjorde det; en incident som redan är löst larmar ingen.
- **Där Microsoft Teams skiljer sig.** Ett kort kan inte säga under ett fält vad som är fel: ett värde som inte passar nämns i ett svar, och kortet ligger kvar för att rättas och skickas igen. Ett fält för datum och tid är en dag och en tid, i din egen tidszon. En äldre Teams-klient visar menyn som fler knappar. `incident 42` svarar i konversationen, där alla i den kan se incidenten.
- **Kort från före menyn.** De behåller sin knapp **Execute On-Call Policy**, och den fungerar fortfarande: **Page Someone** larmar också en jourpolicy. Larm och episoder behåller sina.

## Agera på incidenter, larm och händelser från Microsoft Teams

Knapparna på OneUptimes kort agerar som den person som trycker på dem, i en personlig chatt, en kanal eller en gruppchatt: som det OneUptime-konto som personens Microsoft Teams-konto är anslutet till, med det kontots behörigheter i projektet. **Acknowledge**, **Resolve**, **Change State**, **Add Note** och **Execute On-Call Policy** på en incident, ett larm eller en episod, och **Mark as Ongoing**, **Mark as Complete**, **Change State** och **Add Note** på en underhållshändelse, gör var och en den ändring som samma åtgärd gör i OneUptime, och den tillskrivs den personen där: postens tillståndstidslinje och feed visar vem som ändrade dess tillstånd, och anteckningen är personens. En anteckning som sparas från ett meddelande med en reaktion publiceras på samma sätt.

- **Vem som får använda dem.** De som får göra samma ändring i OneUptime. Att bekräfta, lösa eller ändra tillståndet för en incident kräver behörighet att ändra dess tillstånd: **Projektägare**, **Projektadministratör**, **Projektmedlem**, **Incidentadministratör** och **Incidentmedlem**, eller **Create Incident State Timeline** i en anpassad roll. Ett larm, en episod eller en underhållshändelse kräver samma behörighet för sin egen typ (**Create Alert State Timeline**, till exempel), och en anteckning kräver behörighet att publicera den typen av anteckning. Precis som tillståndspanelen i OneUptime kräver de inte behörighet att redigera själva incidenten eller larmet. Alla andra får veta det, och inget ändras.
- **Vilka poster.** De som personen får läsa, precis som i OneUptime: med en roll som är begränsad till vissa etiketter, de incidenter, larm, episoder och händelser som har dem. En knapp på någon annan post säger varför, och inget ändras: på en incident som personens roll inte når, "your access in this project does not include this incident. Ask a Project Admin for access to it."; på en privat incident som personen inte är ägare till, "this incident is private, so only its owners, Project Owners and Project Admins can see it. Ask one of them to add you as an owner."; och på en som har raderats sedan dess, "the incident was not found. It may have been deleted." På OneUptime Cloud avvisas en ändring som projektets plan inte omfattar, med den plan som krävs.
- **Vad Change State erbjuder.** De tillstånd som personen får läsa och som posten får gå vidare till, i projektets ordning: inget före det tillstånd den är i, för en episod som för en incident, ett larm eller en underhållshändelse, eftersom en tillståndsändring aldrig flyttar en post uppåt i sin lista igen (se [Ordningen är en verklig begränsning](/docs/incidents/states-and-severities#ordningen-är-en-verklig-begränsning-inte-en-visningspreferens)). Ett tillstånd som [bara är för vissa etiketter](/docs/incidents/states-and-severities#begränsa-ett-tillstånd-till-vissa-incidenter) utelämnas när posten inte har någon av dem. När personen inte får läsa något säger boten "No incident states are available to you in this project. Ask a Project Admin for access to them."; när posten är i det sista tillstånd den kan nå säger den "There is no later state to move this incident to." Ingen av dem visar ett tomt kort.
- **Add Note på en privat incident.** En privat incident tar inga offentliga anteckningar, så dess kort frågar inte efter anteckningstyp och lägger till en privat anteckning. Ett kort som skickades innan den gjordes privat lägger också till en privat anteckning, och säger det. Se [Privata incidenter tar bara privata anteckningar](/docs/incidents/notes-owners-and-feed#privata-incidenter-tar-bara-privata-anteckningar).
- **Var personen får svar.** I ett svar i samma konversation, kortets tråd i en kanal, som nämner personen, så att Microsoft Teams aviserar dem. En knapp som trycks för sent säger vem som hann först, och när, till exempel "Incident INC-2 was already acknowledged by Simon Lee at 6:07 PM."
- **Om personens konto inte är anslutet.** Svaret ber personen ansluta det, med knappen **Connect Microsoft Teams account**. Knappen öppnar personens egna Microsoft Teams-inställningar i OneUptime och ansluter kontot i ett steg, efter inloggning i OneUptime om det behövs. Sedan slutför OneUptime det personen tryckte på, som personen, och svarar i samma konversation; för en knapp som öppnar ett formulär, eller ett kommando, ber det personen trycka på den eller skriva det igen. Knappen fungerar en gång, i 30 minuter, och bara för det Microsoft-konto som tryckte på den.

## Godkänn en åtgärd som OneUptime AI föreslår

En åtgärd som OneUptime AI föreslår för godkännande skickas till incidentens eller larmets kanaler som ett kort med dess ändringar och tre knappar. **Review and approve** svarar med ett kort med allt som åtgärden kör och **Approve and run**, som kör exakt det, som den person som trycker; när åtgärden är godkänd tas det kortet bort, och personen får veta att åtgärden görs. **Dismiss** avvisar åtgärden, och **View in OneUptime** öppnar incidenten eller larmet. De agerar som den person som trycker på dem, liksom varje knapp på OneUptimes kort: ett godkännande kräver behörighet att godkänna åtgärder i projektet och, för en åtgärd på ett kluster eller en resurs, att redigera den. En åtgärd som ändrades efter att dess kort skickades avvisas, och inget körs. Se [Godkänn eller avvisa en åtgärd från Slack eller Microsoft Teams](/docs/ai/ai-sre#godkänn-eller-avvisa-en-åtgärd-från-slack-eller-microsoft-teams).

## Godkänna en offentlig anteckning

När projektets offentliga anteckningar behöver godkännas och du slår på Microsoft Teams för **Godkännande av offentliga anteckningar** i dina aviseringsinställningar, kommer varje offentlig anteckning som väntar på ett steg som du godkänner som ett kort till din personliga chatt med OneUptime-boten: vem som skickade den, vilket steg den väntar på, anteckningen och tre knappar. **Approve** godkänner den för det steget; i det sista steget heter knappen **Approve and publish**, och anteckningen publiceras direkt. **Reject** svarar med ett kort som frågar **Why are you rejecting it?**: en motivering krävs, och anteckningens författare ser den; när anteckningen har avvisats tas kortet bort. **View in OneUptime** öppnar anteckningen. Knapparna agerar som du, enligt samma regler som i OneUptime: du måste vara angiven på steget, själv eller genom ett team, och du kan inte avgöra en anteckning du själv skickade eller godkänna två steg av samma anteckning. Boten svarar i samma chatt. Ett tryck efter att någon annan har avgjort, eller efter att anteckningen eller dess steg har ändrats, avgör ingenting och säger vad som hände. När anteckningen är avgjord ändras varje godkännares kort om den, även ditt, så att det säger vad som hände: godkänd för sitt steg och vem den väntar på nu, publicerad, avvisad, ändrad eller skickad för godkännande igen, publicerad utan godkännande, eller borttagen. Det behåller **View in OneUptime**, och **Approve** och **Reject** är borta. Om ditt Microsoft Teams-konto inte är kopplat ber svaret dig koppla det, och OneUptime godkänner anteckningen åt dig när du har gjort det; tryck på **Reject** igen. Om godkännandestegen ändras medan en anteckning väntar, och den inte längre väntar på ditt steg eller du inte längre tillfrågas, ändras även ditt meddelande om den, och de som den nu väntar på får ett eget meddelande. Se [Godkännande av offentliga anteckningar](/docs/incidents/notes-owners-and-feed#godkännande-av-offentliga-anteckningar).

## Koppla från

- **Koppla från** kopplar bara från ditt eget Microsoft Teams-konto och tar samtidigt bort din aviseringsmetod för Microsoft Teams.
- **Uninstall OneUptime from Microsoft Teams**, på **Projektinställningar** > **Arbetsyta** > **Microsoft Teams**, kopplar från projektet. OneUptime slutar publicera i Microsoft Teams, och menyerna **Arbetsyta** slutar visa det. Aviseringsreglerna och sammanfattningarna sparas tills du ansluter igen.

> [!WARNING]
> Att avinstallera kopplar också från varje medlems eget Microsoft Teams-konto i projektet, och tar bort aviseringsmetoderna för Microsoft Teams och de steg i ”Så når man mig” som använde dem. Ett projekt är anslutet till en enda Microsoft 365-organisation: för att flytta det till en annan väljer du i stället **Connect a Different Organization** i samma meny. Det avinstallerar OneUptime på samma sätt och ber sedan en Microsoft 365-administratör i den andra organisationen om samtycke.

## Felsökning

:::details Ett test säger att OneUptime-appen inte är installerad i teamet
Microsoft avvisade publiceringen eftersom boten inte finns i det teamet. Lägg till appen i teamet (se [Anslut Microsoft Teams](#anslut-microsoft-teams)) eller, för en privat kanal, i själva kanalen. Att lägga till den i ett team gör ingenting för de andra.
:::

:::details Microsoft Teams-kortet eller en regel visar Fungerar inte
Projektets Microsoft Teams-kort visar **Fungerar inte**, sedan när och vad Microsoft Teams svarade, när det avvisar varje inlägg som OneUptime gör för projektet: en Teams-administratör blockerade appen (`403 BotDisabledByAdmin`), eller anslutningen förlorade sin åtkomst (`403`, eller en `401` från Microsoft Graph). OneUptime får veta det vid det första inlägget som Microsoft avvisar. Projektägarna och Projektadministratörerna får e-post en gång varje gång det händer, och **Inställningarnas hälsa** listar det. Avblockera appen i Teams administrationscenter om den blockerades, och tryck sedan på **Anslut igen** på kortet, som ber en Microsoft 365-administratör om medgivande igen: aviseringsreglerna behålls. När Bot Framework avvisar serverns egen bot (`401`, `BotNotRegistered`) misslyckas alla projekts inlägg, och det hjälper inte att ansluta igen: kortet förblir som det är, och OneUptime-hälsa i Admin Dashboard säger vad serverns administratörer måste åtgärda.

En regel vars team eller kanal avvisar dess inlägg, eftersom appen inte finns i teamet eller kanalen har tagits bort, visar **Fungerar inte** på sitt kort och under **Aviseringsregler**, med det som Microsoft svarade. Lägg till appen i teamet, eller välj en annan kanal på regeln. Nästa inlägg som går ut där rensar det, och det gör även en ändring av regeln. När Microsoft är upptaget (`429`, `503`) markeras ingenting.
:::

:::details Microsoft Teams anslöts inte
När Microsoft skickar tillbaka dig utan en anslutning säger sidan du började på **Microsoft Teams anslöts inte**, och en mening säger varför: du saknar behörigheten, länken var redan använd eller hade gått ut, du loggade in i en annan Microsoft 365-organisation, eller din organisation har inga team ännu. Se [Anslutningen slutfördes inte](/docs/self-hosted/microsoft-teams-integration#anslutningen-slutfördes-inte) för varje mening och vad du ska göra.
:::

:::details Boten säger att mitt konto inte är anslutet
Tryck på **Connect Microsoft Teams account** i botens svar för att ansluta det i ett steg, eller länka det under **Användarinställningar** > **Arbetsyta** > **Microsoft Teams** med **Connect my account with Microsoft Teams**. I båda fallen loggar du in i den organisation som projektet är anslutet till, som gäst om du är gäst där. Är du gäst och har tidigare anslutit din egen organisations konto, anslut det igen.
:::

:::details Microsoft säger att det valda kontot inte finns i klientorganisationen
Varje Microsoft-inloggning för ett projekt går till den Microsoft 365-organisation som projektet är anslutet till och som kortet **Admin Consent Completed** namnger. Ett konto som inte finns i den organisationen stoppar Microsoft på sin egen sida (`AADSTS50020`), och du skickas inte tillbaka. Logga in med ditt konto i den organisationen. För att i stället ansluta projektet till din organisation väljer du **Connect a Different Organization** i kortets meny och låter en Microsoft 365-administratör i din organisation ge samtycke.
:::

:::details Alla aviseringar misslyckas på en egenvärdad server
Teams-appen som är installerad i dina team måste vara det paket som din server byggde, och Microsoft måste kunna nå din servers bot-slutpunkt. Se felsökningen i [Microsoft Teams-integration](/docs/self-hosted/microsoft-teams-integration#felsökning).
:::

## Nästa steg

:::cards
- [Slack](/docs/workspace-connections/slack): Samma aviseringar och åtgärder i Slack.
- [Videosamtal](/docs/workspace-connections/video-calls): Ge varje incident ett samtal, publicerat med dess uppdateringar.
- [Microsoft Teams-integration](/docs/self-hosted/microsoft-teams-integration): Konfigurera Teams-boten på en egenvärdad server.
- [Deklarera en incident](/docs/incidents/declaring-incidents): Alla sätt som en incident börjar på, och vad som körs när den gör det.
:::
