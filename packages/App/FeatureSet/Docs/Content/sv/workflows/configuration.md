# Arbetsflödeskonfiguration & säkerhet

Det här behöver du veta innan du riktar ett arbetsflöde mot riktig trafik: hur du slår på det säkert, vem som får göra vad, hur hemligheter och URL:er förblir privata, vad ett arbetsflödes steg får ändra och de gränser som varje körning arbetar inom.

:::cards
- [Gå live](#slå-på-eller-av-ett-arbetsflöde): Testa med Kör arbetsflöde medan det är avstängt och slå sedan på det.
- [Behörigheter](#behörigheter): Arbetsflödesrollerna och de enskilda behörigheterna bakom dem.
- [Vad steg får göra](#vad-arbetsflödessteg-får-göra): Steg agerar som Projektadministratör i arbetsflödets projekt.
- [Gränser](#plangränser): Körningar per plan, körtid och anrop mellan arbetsflöden.
:::

## Slå på eller av ett arbetsflöde

Varje arbetsflöde har en brytare, **Aktiverad**, högst upp i sin **Byggare** och på sin sida **Översikt**. När den är avslagen är dess utlösare pausad — webhook-anrop, inkommande e-post, schemalagda tider, OneUptime-händelser och andra arbetsflödens **Kör ett annat arbetsflöde**-steg startar det inte. **Kör arbetsflöde** och **Run just this step** gör det: en körning som du startar själv medan arbetsflödet är avstängt är en **Testkörning**. Nya arbetsflöden börjar inaktiverade.

Använd den här brytaren som din ”redo att köra”-spärr:

:::steps
1. Bygg arbetsflödet.
2. Klicka på **Kör arbetsflöde** i **Byggare** med realistiska värden, medan arbetsflödet fortfarande är avstängt. Körningen är en **Testkörning**: varje block körs på riktigt, så rikta det först mot en testkanal eller en testpost.
3. Öppna körningen och kontrollera att varje block gick dit du förväntade dig. Se [Körningar](/docs/workflows/runs-and-logs).
4. Slå på **Aktiverad** när det är klart: därefter aktiveras dess utlösare av riktiga händelser.
:::

Att slå av ett arbetsflöde hindrar dess utlösare från att starta nya körningar. En körning som redan pågår gör klart, men en körning som dess utlösare startade och som väntar vid ett **Paus**-block avbryts när den vaknar. Testkörningar fortsätter. För att slå på eller av flera på en gång markerar du dem i listan **Arbetsflöden** och väljer **Aktivera** eller **Inaktivera** under **Massåtgärder**.

## Arkivera ett arbetsflöde

Arkivera ett arbetsflöde som du inte längre behöver men vill behålla. Ett arkiverat arbetsflöde:

- **Körs aldrig**, från någon utlösare. Manuella körningar och **Run just this step**, webhook-anrop, scheman, OneUptime-händelser, inkommande e-post och andra arbetsflödens **Kör ett annat arbetsflöde**-steg avvisas alla. Ett webhook-anrop till ett arkiverat arbetsflöde får ett fel som säger att arbetsflödet är arkiverat.
- **Stoppar körningar som väntar.** En körning som sover i ett **Paus**-steg avbryts när den vaknar, och en körning som stod i kö men ännu inte hade startat slutar med "Workflow was archived before this run started, so it did not run."
- **Försvinner från listan över arbetsflöden.** Du hittar det under **Arbetsflöden → Avancerad → Arkiverad**.
- **Behåller allt.** Dess steg, variabler, ägare, etiketter och körningshistorik förblir som de var.

För att arkivera ett arbetsflöde öppnar du det, går till **Inställningar** och klickar på **Arkivera**. För att arkivera flera markerar du dem i listan **Arbetsflöden** och väljer **Arkivera**.

För att få tillbaka ett arbetsflöde öppnar du **Arbetsflöden → Avancerad → Arkiverad**, markerar det och väljer **Avarkivera**, eller så öppnar du det och klickar på **Avarkivera** i banderollen högst upp på dess sidor.

Arkivering och brytaren **Aktiverad** är två skilda saker. Arkivering rör inte brytaren, så ett arbetsflöde som var påslaget körs igen så snart det avarkiveras, och ett som var avslaget förblir avslaget. Sidan **Arkiverad** visar i sin kolumn **När det avarkiveras** vilket som är vilket.

Ett exporterat arbetsflöde tar aldrig med sitt arkiverade läge, så en importerad kopia är aldrig arkiverad.

## Ägare och etiketter

| Vad               | Var                                                | Vad det gör                                                                                                                                               |
| ----------------- | -------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Ägare**         | Arbetsflödets sida **Ägare**                       | Användarna och teamen som ansvarar för arbetsflödet. En roll som är begränsad till det dess team äger når de arbetsflöden som det teamet äger.             |
| **Etiketter**     | Arbetsflödets sida **Översikt**                    | Märkningar för att gruppera arbetsflöden efter team, integration eller miljö. Filtrera listan **Arbetsflöden** på etikett och begränsa en roll till vissa etiketter. |
| **Etikettregler** | **Arbetsflöden → Inställningar → Etikettregler**   | Sätt etiketter på nya arbetsflöden automatiskt, utifrån mönster i deras namn eller beskrivning.                                                           |
| **Ägarregler**    | **Arbetsflöden → Inställningar → Ägarregler**      | Tilldela ägare till nya arbetsflöden automatiskt.                                                                                                         |

Se [Etikett- och ägarregler](/docs/configuration/label-and-owner-rules) för hur reglerna matchar.

## Hemligheter

Markera en variabel som **hemlig** om den innehåller något känsligt: dess värde rensas då bort från körningsloggar och stegspår. Ingen variabels värde kan läsas tillbaka när det har sparats, hemligt eller inte, varken i instrumentpanelen eller via API:t, och när en variabel väl är hemlig förblir den hemlig.

Använd hemliga variabler för:

- API-nycklar till externa tjänster.
- Autentiseringstoken.
- Signeringsnycklar för webhooks.
- Allt som du inte vill att någon med bara läsåtkomst ska se.

Klistra inte in en hemlighet direkt i ett block — värden som `Authorization: Bearer eyJh...` blir synliga i arbetsflödet och i loggarna. Använd `{{global.variables.MY_SECRET}}` i stället.

Om hemligheten är en OAuth-åtkomsttoken som går ut gör du variabeln till en [OAuth 2.0-variabel](/docs/workflows/variables#oauth-20-variabler-token-som-förnyar-sig-själva). OneUptime hämtar då token från din identitetsleverantör och förnyar den varje gång ett arbetsflöde är på väg att använda en utgången token. OAuth 2.0-variabler är alltid hemliga, och deras autentiseringsuppgifter är krypterade i databasen.

## Exportera och importera arbetsflöden

Du kan flytta ett arbetsflöde mellan projekt, eller mellan en självhostad installation och OneUptime Cloud, som en JSON-fil.

:::tabs
@tab Exportera
Öppna arbetsflödet, gå till **Inställningar** och klicka på **Exportera Arbetsflöde**. För att lägga flera arbetsflöden i en fil markerar du dem i listan **Arbetsflöden** och väljer **Exportera JSON**.
@tab Importera
Klicka på **Importera JSON** i listan **Arbetsflöden** och välj en fil som exporterats från valfritt OneUptime-projekt. Ett arbetsflöde vars namn projektet redan har importeras med "(Imported)" efter namnet.
:::

Filen innehåller arbetsflödets namn, beskrivning, aktiveringsläge och graf. Den innehåller medvetet inte:

- **Webhookens hemliga nyckel.** En ny genereras när arbetsflödet skapas, så ett importerat arbetsflöde har en annan webhook-URL — kopiera den från det nya arbetsflödets Webhook-utlösare. Allt som anropade originalet måste pekas om.
- **Adressen för inkommande e-post.** Ett importerat arbetsflöde med en Inkommande e-post-utlösare får en egen adress — kopiera den från det nya arbetsflödets utlösare. Allt som skickade e-post till originalet måste få den nya adressen.
- **Globala variabler.** Ett block som läser `{{global.variables.MY_SECRET}}` behåller den referensen, men värdet finns inte i filen. Skapa variablerna i målprojektet innan du kör det importerade arbetsflödet.
- **Ägare och etiketter.** Ditt projekts egna etikett- och ägarregler körs mot det importerade arbetsflödet, precis som om du hade skapat det manuellt.

Ett importerat arbetsflöde skapas alltid **disabled**, även om det var aktiverat där det exporterades från — dess graf kan peka på monitorer, jourpolicyer eller andra arbetsflöden som inte finns i målprojektet. Granska det, testa det med **Kör arbetsflöde** och slå sedan på det. Att duplicera ett arbetsflöde fungerar på samma sätt, så att en kopia aldrig börjar köras sida vid sida med originalet innan du har redigerat den.

Eftersom grafen följer med oförändrad följer allt som skrivits direkt i ett block också med. Det är det praktiska skälet till att hålla autentiseringsuppgifter i hemliga variabler: exporterar du ett arbetsflöde med en hårdkodad token ger du den token till den som får filen.

## Webhook-säkerhet

Webhook-utlösare ger dig en unik URL. Alla som känner till URL:en kan anropa den. Så skyddar du dig mot oavsiktliga eller oönskade anropare:

- Behandla URL:en som ett lösenord. Dela den inte offentligt och checka inte in den i ett offentligt repo. Webhook-utlösaren döljer URL:ens hemliga nyckel tills du klickar på **Visa**, och **Kopiera URL** kopierar URL:en utan att visa den.
- Om URL:en läcker klickar du på Webhook-utlösaren i **Byggare** och sedan på **Återställ URL**. Arbetsflödet får en ny URL och den gamla slutar fungera direkt.
- Om utlösaren säger att dess URL slutar med arbetsflödets ID återställer du den. Arbetsflöden som skapades innan webhook-URL:er fick en egen hemlig nyckel använder i stället arbetsflödets ID, och det kan alla som kan öppna arbetsflödet se.
- För känsliga arbetsflöden ber du det anropande systemet att skicka en delad token som header (som `X-Webhook-Token`) och kontrollerar den med ett **Om / Annars**-block innan något viktigt händer. Spara den förväntade token som en hemlig variabel.
- För mycket känsliga arbetsflöden är en utlösare för OneUptime-händelser och ett manuellt importsteg att föredra framför en offentlig webhook.

Bara personer som kan redigera arbetsflödet — **Projektägare**, **Projektadministratör**, **Arbetsflödesadministratör** eller **Edit Workflow** — kan se eller återställa dess webhook-URL. Alla som har URL:en kan starta arbetsflödet varifrån som helst, utan att logga in, så alla andra ser en notering om vem de kan fråga i stället. Det gäller även en **Arbetsflödesmedlem**, som kör arbetsflödet manuellt från **Byggare**.

## Säkerhet för inkommande e-post

Inkommande e-post-utlösaren ger arbetsflödet en egen adress, och alla som känner till adressen kan skicka e-post till den. Delen före `@` är arbetsflödets hemliga nyckel, så behandla adressen som ett lösenord:

- Publicera den inte och lägg den inte i ett offentligt repo. Utlösaren döljer nyckeln tills du klickar på **Visa**, och **Kopiera adress** kopierar adressen utan att visa den.
- Om adressen läcker klickar du på Inkommande e-post-utlösaren i **Byggare** och sedan på **Återställ adress**. Arbetsflödet får en ny adress, och e-post till den gamla ignoreras från och med då.
- Vem som helst kan sätta vilken avsändare som helst på ett e-postmeddelande, så **Från** bevisar inte vem som skickade det. Innan ett arbetsflöde gör något viktigt kontrollerar du något som bara den riktiga avsändaren vet — en token i ämnet eller i en header — med ett **Om / Annars**-block. Spara den förväntade token som en hemlig variabel.
- Nyckeln döljs i allt som körningen tar emot — **Till**, **CC**, headers och innehållet — eftersom körningens logg är synlig för alla som kan läsa arbetsflödets körningar.

Bara personer som kan redigera arbetsflödet — **Projektägare**, **Projektadministratör**, **Arbetsflödesadministratör** eller **Edit Workflow** — kan se eller återställa dess adress. Alla andra ser en notering om vem de kan fråga.

## Utgående nätverksåtkomst

API-block och andra HTTP-block gör sina förfrågningar från OneUptime, och IRC-blocket ansluter från OneUptime till IRC-serverns port. Om du kör självhostat måste du se till att din installation kan nå tjänsterna du anropar. Om du använder OneUptime Cloud finns våra utgående IP-intervall i [IP-adresser](/docs/configuration/ip-addresses), så att du kan tillåta dem i andra änden.

Vilka adresser ett block får nå beror på blocket:

| Block                                                          | Loopback, link-local, molnmetadata                                           | Privata nätverksadresser                                                                                                                          |
| -------------------------------------------------------------- | ---------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| **API**- och **Mattermost**-block samt förfrågningar från **Kör egen JavaScript** | Avvisas, om inte den exakta värden står i `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` | Avvisas, om inte en administratör för en självhostad installation tillåter dem med `ALLOW_PRIVATE_NETWORK_WEBHOOKS` eller `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` |
| **Skicka e-post**, **IRC** och OAuth 2.0-token-URL:er             | Avvisas                                                                      | Avvisas i OneUptime Cloud. Tillåts på en självhostad installation, om inte `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` är `true`                       |
| Slack, Microsoft Teams, Discord och Telegram                   | Avvisas                                                                      | Avvisas: vart och ett skickar bara till sin egen tjänsts adresser                                                                                 |

Se [Åtkomst till privata nätverk](/docs/self-hosted/private-network-access) för hur en administratör för en självhostad installation öppnar för dem.

## AI-komponenter

**Generera text med AI** skickar en förfrågan till en LLM: projektets standard-LLM-leverantör, eller installationens globala leverantör när projektet inte har någon. Konfigurera leverantörer under **Projektinställningar → AI → LLM-leverantörer**, och lägg aldrig en leverantörs API-nyckel eller en egen slutpunkt i ett arbetsflöde.

Vad leverantören tar emot, och vad modellen kan göra med det:

- **Bara det du lägger i blocket.** OneUptime skickar en fast säkerhetsinstruktion och sedan blockets **Systeminstruktioner**, **Prompt** och **Kontext**, med deras referenser ifyllda. **Kontext** kommer sist, efter en markör, och säkerhetsinstruktionen talar om för modellen att allt efter markören är opålitliga data, även text som ser ut som instruktioner.
- **Inget annat.** Utlösarens data, arbetsflödets historik, andra blocks utdata, projektposter, telemetri och hemligheter bifogas aldrig. De lämnar bara OneUptime när du hänvisar till dem i någon av de tre inställningarna. Är **Använd observerbarhetsverktyg** på går det som modellen slår upp, till exempel loggar och incidenter, också till leverantören.
- **Text, och inga verktyg om du inte slår på dem.** Modellen kan inte göra HTTP-förfrågningar eller ändra data. Den kan bara fråga OneUptime när **Använd observerbarhetsverktyg** är på, och bara läsa. En leverantörs ytterligare parametrar släpper bara igenom en lista över tillåtna fält som enbart justerar genereringen: de kan inte ersätta meddelandena, lägga till verktyg, webbsökning eller andra datakällor, be om något annat än text eller om flera svar, låta leverantören behålla förfrågan eller höja blockets gräns för utdata. Fält som OneUptime inte känner till släpps.
- **Modellen är din administratörs val.** Om genereringen måste hållas frånkopplad väljer du en modell som inte hämtar något på egen hand hos leverantören.

Vad som loggas:

- Körningens logg döljer blockets **Systeminstruktioner**, **Prompt**, **Kontext** och **Svar**. Senare block kan fortfarande använda dem under körningen, och ett block som du infogar något av dem i loggar det enligt sina egna regler, så att infoga ett är ett val att visa det.
- Leverantören, modellen, antalet token, **LLM-logg-ID** och ett säkert felmeddelande förblir synliga, för drift och fakturering. En leverantörs råa fel hålls utanför alla loggar, eftersom en leverantör kan upprepa förfrågan i det.
- Varje anrop listas under **Projektinställningar → AI → AI-aktivitet** med leverantör, modell, status, token, kostnad och fakturering, utan prompten, svaret eller det råa felet.

Vad blocket kräver, och vad det kostar:

- **Aktivera AI** måste vara påslaget under **Projektinställningar → AI → AI-funktioner**. I OneUptime Cloud behöver projektet också planen Growth eller högre och ett betalt abonnemang. Självhostade installationer utan fakturering har inget plankrav.
- Anrop via en global leverantör med kostnad använder projektets AI-krediter.
- Varje anrop räknas mot [projektets egna dagliga AI-gränser](/docs/ai/ai-sre#projektets-egna-dagliga-gränser), när en Projektägare anger dem. När en gräns är nådd tar blocket **Fel** utan att kontakta modellen, fram till midnatt UTC.

| Gräns                                                         | Värde                                                                    |
| ------------------------------------------------------------- | ------------------------------------------------------------------------ |
| **Systeminstruktioner**, **Prompt** och **Kontext** tillsammans | 50 000 tecken                                                          |
| **Temperatur**                                               | Från `0` till `1`                                                        |
| **Högsta antal utdatatokens**                                     | Från `1` till `4096`, `1024` som standard                                |
| En förfrågan                                                  | Görs en gång, i högst 60 sekunder                                        |
| Anrop samtidigt                                               | 3 per projekt. Fler tar **Fel**, och en senare körning kan försöka igen. |

Fel i validering, konfiguration, åtkomst, gränser, krediter, samtidighet, leverantör och tidsgräns tar alla vägen **Fel**, med orsaken i **Fel**. Koppla den vägen innan arbetsflödet går live.

> [!WARNING]
> Varje värde du hänvisar till är data som du skickar till leverantören. Lägg inte en hemlig variabel i prompten eller kontexten om inte leverantören är godkänd för att ta emot den. En självhostad lokal leverantör som Ollama håller förfrågningarna inom din egen infrastruktur; en hostad leverantör tar emot dem enligt sina egna villkor för databehandling.

## Behörigheter

Arbetsflöden följer projektets rollbaserade åtkomstkontroll. De tre arbetsflödesrollerna:

- **Arbetsflödesadministratör** — bygger arbetsflöden: skapar, ändrar, kör och tar bort dem, och hanterar variablerna de använder.
- **Arbetsflödesmedlem** — använder dem: öppnar arbetsflöden och deras körningar, och kör ett arbetsflöde manuellt med **Kör arbetsflöde**. En medlem kan inte skapa, ändra eller ta bort ett arbetsflöde, eller köra ett av dess steg för sig. **Byggare** visar dem ett arbetsflöde som det är, märkt **Endast visning**: Ett steg öppnas för att läsas, och inget de gör där sparas.
- **Arbetsflödestittare** — läser arbetsflöden och deras körningar.

**Projektägare** och **Projektadministratör** kan göra allt som en Arbetsflödesadministratör kan. **Projektmedlem** kan skapa och ta bort arbetsflöden, men inte ändra eller köra dem.

De enskilda behörigheterna, för ett team eller en API-nyckel som behöver exakt en sak:

- **Create / Read / Edit / Delete Workflow** — de grundläggande behörigheterna på själva arbetsflödet. Att ändra ett arbetsflöde, inklusive att slå på eller av och arkivera det, kräver **Edit Workflow**; **Delete Workflow** tar bara bort.
- **Edit Workflow** — är också det som krävs för att köra ett steg för sig med **Run just this step**, och för att se eller återställa ett arbetsflödes webhook-URL och adress för inkommande e-post. Att köra ett helt arbetsflöde manuellt kräver **Edit Workflow**, **Arbetsflödesadministratör** eller **Arbetsflödesmedlem**.
- **Read Workflow Log** — krävs för att se körningar.
- **Create / Read / Edit / Delete Workflow Variables** — hantering av globala variabler och arbetsflödesvariabler.

En manuell körning når bara arbetsflöden som du kan öppna: en roll som är begränsad till vissa etiketter, eller till arbetsflödena som ditt team äger, kör bara dem. Den som inte kan köra ett arbetsflöde ser **Kör arbetsflöde** nedtonad, med orsaken i verktygstipset.

Ett arbetsflöde som körs som **Projektägare** eller som en anpassad roll ändras och körs manuellt bara av personer som själva har de behörigheterna; alla andra kan bara titta på det i **Byggare**. Se [Kör som](#kör-som).

Ge dem som bygger automatisering **Arbetsflödesadministratör**, och dem som bara startar den **Arbetsflödesmedlem**. Spara redigeringsåtkomst till variabler för dem som hanterar projektets hemligheter. Se [Användare, team och behörigheter](/docs/permissions/index) för hur roller tilldelas.

## Vad arbetsflödessteg får göra

De steg som läser och ändrar OneUptime-poster — komponenterna Find, Create, Update och Delete, och utlösarna On Create, On Update, On Create or Update och On Delete — agerar som en **Projektadministratör** i arbetsflödets projekt. Vem som än byggde arbetsflödet möter ett steg samma kontroller som en Projektadministratör möter i instrumentpanelen och API:t:

- **Bara arbetsflödets eget projekt.** Ett steg läser och skriver posterna i det projekt som arbetsflödet tillhör och inget annat, och en Update flyttar aldrig en post till ett annat projekt.
- **Bara det en Project Admin får göra.** Ett steg kan inte göra det som bara **Projektägare** och behörigheter för fakturering eller borttagning av projektet tillåter, och det kan inte läsa vem som skapade en sond eller en AI-agent, vilket bara Projektägare ser.
- **Inte vem som har åtkomst.** Med standardbehörigheterna skapar, ändrar och tar ett steg inte bort team, teammedlemmar, teambehörigheter eller anpassade roller, även om en Projektadministratör får det. Den som bygger ett arbetsflöde bestämmer vad dess steg gör, och det kan vara en **Projektmedlem**, så ett steg som kunde det skulle ge den som byggde det åtkomst som den inte har fått, som **Projektadministratör**. Steget avvisas, och körningens logg nämner den behörighet som ändringen kräver och säger att du ska välja **Kör som** i arbetsflödets **Inställningar**: ett arbetsflöde som körs som **Projektägare**, eller som en anpassad roll med den behörigheten, får göra ändringen (se [Kör som](#kör-som)). Inget steg i ett arbetsflöde ändrar API-nycklar, enkel inloggning eller SCIM-inställningar, oavsett vad arbetsflödet körs som. Utlösare och Find-steg för dessa poster fungerar som förut.
- **Inte projektets hemligheter, eller det som dess runbooks kör.** Med standardbehörigheterna skapar, ändrar och tar ett steg inte bort runbook-variabler, övervakningshemligheter, anslutningar till BI-verktyg eller threat intel-flöden, även om en Projektadministratör får det. En runbooks steg körs på dina egna maskiner med dess variablers värden ifyllda så som de är skrivna, och var och en av de andra innehåller en autentiseringsuppgift som OneUptime bara lämnar till de Runners, monitorer eller den server som den anger. Den som bygger ett arbetsflöde bestämmer vad dess steg gör, och det kan vara en **Projektmedlem**, så ett steg som kunde det skulle låta den som byggde det ändra vad en runbook som en **Projektadministratör** har skrivit kör, eller skicka en autentiseringsuppgift som den inte får läsa vart den vill. Steget avvisas, och körningens logg nämner den behörighet som ändringen kräver och säger att du ska välja **Kör som** i arbetsflödets **Inställningar**: ett arbetsflöde som körs som **Projektägare**, eller som en anpassad roll med den behörigheten, får göra ändringen (se [Kör som](#kör-som)). Utlösare och Find-steg för dessa poster fungerar som förut.
- **Inte läsning av inställningar som innehåller autentiseringsuppgifter.** En Projektadministratör får läsa SMTP-servrar, leverantörer för samtal och SMS, SNMP-autentiseringsuppgifter, videosamtalsanslutningar och API-nycklar, men det lånas aldrig ut till ett steg, oavsett vem som byggde eller sparade arbetsflödet. Ett steg kan inte ange någon av dessa inställningar, som SMTP-servern en statussida skickar e-post med eller API-nyckeln en behörighet ges till. Steget avvisas, och dess körlogg säger att en person som får läsa dem (läsbehörigheten för den sortens inställning, eller en Projektägare eller Projektadministratör) måste göra ändringen. Ett steg som behåller inställningen som en post redan anger, eller tömmer den, avvisas inte.
- **Inte privata incidenter, larm och episoder.** En Projektadministratör ser varje privat incident, larm och episod, men det lånas aldrig ut till ett steg, oavsett vem som byggt eller sparat arbetsflödet. Ett steg hittar ingen privat post, ändrar ingen och lägger inte till något till en, och ett arbetsflöde startar inte på en sådan post eller på något som hör till den, vare sig en händelse på en post eller **Kör arbetsflöde** startar det. Den som bygger ett arbetsflöde bestämmer vart det stegen läser skickas — en webhook, ett e-postmeddelande, en chatt, körningsloggen — och det kan vara en **Projektmedlem** som inte får se en privat post. Se [Privata incidenter, larm och episoder](/docs/permissions/index#privata-incidenter-larm-och-episoder).
- **Bara det din plan omfattar.** I OneUptime Cloud avvisas ett steg som skapar eller ändrar något som din plan inte omfattar, med den plan som krävs, precis som i instrumentpanelen. Självhostade installationer utan fakturering har inga plangränser.
- **Inget som OneUptime håller för sig själv.** Det här avvisas för alla, arbetsflöden inräknade:
  - att redigera eller ta bort en flödespost (flödena för incidenter, larm, episoder, monitorer, jourpolicyer och schemalagt underhåll);
  - att skriva en aviseringslogg (loggarna för SMS, samtal, e-post, WhatsApp, Telegram, push, webhooks och arbetsytemeddelanden);
  - värden som OneUptime sätter när saker händer: om en anpassad domäns CNAME är verifierad, ett teams skyddsbrytare (**Is Team Editable**, **Is Team Deleteable**, **Is Permissions Editable**, **Should Have At Least One Member**), vilken incidentroll som är den primära och om den kan tas bort, om en ägare eller medlem har aviserats, påminnelsetider och antal, vem som har jour i ett schema nu och härnäst, en jourkörnings förlopp, en SLO:s aktuella burn rate och error budget, en monitor som pausats av en incident eller en underhållshändelse, en privat statussideanvändares token för lösenordsåterställning och senaste inloggning, de uppgifter en tjänst rapporterar om sig själv (version, runtime, moln), och en detekteringsregels eller ett hotflödes senaste körning;
  - att deklarera en incident från en mall genom att skicka `createdIncidentTemplateId` till **Skapa Incident (en post)** — välj i stället mallen under stegets inställning **Incidentmall**: steget deklarerar då incidenten från den, som Projektadministratör, och registrerar mallen;
  - att ändra vilken post en post tillhör efter att den har skapats, som den monitor en ägarrad gäller eller den incident en anteckning står på.
- **Som ingen person.** En post som ett arbetsflöde skapar namnger ingen skapare, och granskningsloggen anger arbetsflödet, med dess namn vid den tidpunkten, som den som gjorde ändringen.

När en kontroll avvisar ett steg tar steget sin utgång **Fel** utan att göra den avvisade ändringen, och körningens logg nämner steget och orsaken i klartext, till exempel *"Find One Probe" was refused. Workflow steps can do only what a Project Admin of this project can do: …*. Läs den under arbetsflödets [Körningar](/docs/workflows/runs-and-logs). Ett Create Many-steg skapar sina poster en i taget och stannar vid den första som avvisas: posterna det skapade före den behålls.

Steg som pratar med andra system — API, Email, Slack, Microsoft Teams, Discord, Telegram, IRC, Mattermost, Custom Code och Generate Text with AI — läser eller ändrar inte OneUptime-poster, så inget av detta ändrar något för dem.

### Kör som

Som standard körs ett arbetsflöde med behörigheterna ovan, och de flesta arbetsflöden behöver aldrig mer. När ett gör det – till exempel ett arbetsflöde som ger varje nytt team en anpassad roll –, öppnar du dess **Inställningar**, sedan **Fler inställningar**, och väljer **Ändra "Kör som"**:

- Standard: behörigheterna ovan.
- Projektägare: det en **Projektägare** får göra i det här projektet, inklusive att ändra vem som är med i ett team och vad ett team får göra. Bara en Projektägare kan välja det.
- En anpassad roll: exakt det som en av projektets anpassade roller tillåter. Bara den som skulle kunna ge ett team den rollen kan välja den. Ett **Kör Runbook**-steg startar då bara de runbooks som den rollen får köra, och ett **Föreslå en OpenStack-åtgärd**-steg kräver samma sak som att godkänna en åtgärd: behörighet att starta runbook-körningar i projektet.

Oavsett vad arbetsflödet körs som läser ett steg aldrig inställningar som innehåller autentiseringsuppgifter, ser aldrig privata incidenter, larm eller episoder och ändrar aldrig API-nycklar, enkel inloggning eller SCIM-inställningar. När det ger ett team en behörighet eller en roll kan det bara ge det som det själv har, och saknas något nämner körningens logg behörigheten.

Ett arbetsflöde som körs med mer än standardbehörigheterna körs med behörigheterna hos den som gav det dem: den person eller den API-nyckel i projektet som senast valde dess inställning **Kör som** eller sparade dess steg eller variabler. Så att ingen får mer genom det än de själva har:

- Bara personer som har de behörigheterna kan ändra det eller dess variabler, arkivera eller ta bort det, köra det eller ett av dess steg manuellt, eller se dess webhook-URL och inkommande e-postadress. Alla som får redigera det kan fortfarande stänga av det. När det börjar köras med mer än standardbehörigheterna, eller det ändras vad det körs som, får det en ny webhook-URL och en ny inkommande e-postadress, så att kopior av de gamla inte längre startar det.
- En person eller en av projektets API-nycklar kan ge dem, och bara det de själva har och som ingen blockering tar en del av: en nyckels behörigheter, dess anpassade roller inräknade, vägs som en persons. Ett arbetsflödes steg och master-API-nyckeln kan inte ge dem, och att återställa en nyckel kräver varje behörighet nyckeln har.
- Varje körning kontrollerar först att den som gav dem fortfarande har dem: en person som fortfarande är med i projektet, eller en nyckel som fortfarande finns, inte har gått ut och inte har förlorat dem. Om inte stannar körningen före sitt första steg, och dess logg säger varför och vem som kan ge dem igen.
- Det läser inte projektets globala variabler, som alla som får redigera arbetsflödesvariabler kan ändra.
- Ett annat arbetsflödes **Kör ett annat arbetsflöde**-steg kan bara starta det om det arbetsflödet körs med samma behörigheter eller fler.

Ett exporterat, importerat eller duplicerat arbetsflöde körs med standardbehörigheterna, oavsett vad originalet kördes som: den som har mer väljer dess inställning **Kör som** igen.

Varje körning registrerar vad den kördes som och med vems behörigheter, vilket syns i körningens fönster och i en nedladdad logg. [Granskningsloggen](/docs/configuration/audit-logs) registrerar vem som ändrade ett arbetsflödes inställning **Kör som**, en person eller en API-nyckel med namn, och varje ändring som ett steg i ett arbetsflöde gör säger vad steget kördes som och med vems behörigheter. Granskningsloggens filter **Arbetsflöde kört som** och **Arbetsflödets behörigheter givna av** hittar de ändringarna.

Att ta bort en anpassad roll som arbetsflöden körs som skulle stoppa dem, så borttagningen listar dem och frågar vad de ska köras som från och med nu: **Standardbehörigheter** eller en annan anpassad roll du kunde ge ett team. Den som inte kan redigera arbetsflöden kan inte ta bort rollen förrän deras inställning "Kör som" har ändrats. Via API:t nekas borttagning av en sådan roll om inte begäran säger vad de ska köras som i stället: `miscDataProps` med `workflowsRunAs` satt till `Default`, eller till `CustomRole` med rollens id i `workflowsRunAsCustomRoleId`. I Terraform anger du `workflows_run_as_on_delete` på `oneuptime_custom_role`, och `workflows_run_as_custom_role_id_on_delete` för en annan roll, och kör apply innan du tar bort rollen. Med CLI:n lägger du till `--workflows-run-as Default`, eller `--workflows-run-as CustomRole` med `--workflows-run-as-custom-role-id`, i `oneuptime custom-role delete`. Rollens sida listar de arbetsflöden som körs som den under **Arbetsflöden som körs som den här rollen**.

## Plangränser

I OneUptime Cloud kräver arbetsflöden planen Growth eller högre, och varje plan tillåter ett antal körningar under 30 dagar:

| Plan       | Körningar de senaste 30 dagarna |
| ---------- | ------------------------------- |
| Growth     | 500                             |
| Scale      | 2 000                           |
| Enterprise | Ingen praktisk gräns            |

Fönstret är rullande: varje körning som projektet registrerar, manuellt eller från en utlösare, räknas i 30 dagar. På planerna Growth och Scale visar sidan **Arbetsflöden** ett kort, **Arbetsflödeskörningar**, med hur många projektet har använt. När gränsen är nådd registreras nya körningar med statusen **Exekvering överskred aktuell plan** och utförs inte, och detsamma händer medan abonnemanget är obetalt. Ett schemalagt arbetsflöde behåller sitt schema: varje körning som infaller registreras på samma sätt, och det körs igen så snart projektet är under sin gräns igen eller abonnemanget är betalt. Självhostade installationer utan fakturering har ingen gräns. På en plan som inte kör arbetsflöden säger **Byggare** och sidan **Arbetsflöden** det, med en länk för att uppgradera.

## Hur länge en körning får ta

| Gräns                                                             | Standard       | Inställning vid självhosting    |
| ----------------------------------------------------------------- | -------------- | ------------------------------- |
| En körning, från starten eller från att den vaknar efter en **Paus** | 2 minuter  | `WORKFLOW_TIMEOUT_IN_MS`        |
| Ett **Kör egen JavaScript**-block                               | 5 sekunder     | `WORKFLOW_SCRIPT_TIMEOUT_IN_MS` |
| Ett **Paus**-block                                               | Högst 30 dagar | —                               |

Körmotorn kontrollerar tidsfristen före och efter varje block och markerar en körning som har dragit över tiden som **Tidsgränsen överskreds** så snart kontrollen återkommer. Den kan inte avbryta ett block mitt i, så block som väntar på nätverket har egna tidsgränser: en förfrågan från Generate Text with AI ger upp efter högst 60 sekunder, och en OAuth 2.0-tokenförfrågan efter 20. Väntan vid ett **Paus**-block räknas inte mot en körnings tid: körningen läggs åt sidan och får 2 nya minuter när den vaknar.

Ett **Kör egen JavaScript**-block kan använda upp till 128 MB minne. Ett skript som behöver mer än 2 MB tar resten från det som servern har för alla skript, 512 MB. När andra skript använder det väntar det tills de är klara. Väntan räknas inte mot blockets 5 sekunder, men den räknas mot körningens 2 minuter.

## Gräns för att anropa andra arbetsflöden

Komponenten **Kör ett annat arbetsflöde** låter ett arbetsflöde starta ett annat. För att förhindra loopar där arbetsflöde A startar B, som startar A igen, avvisas en kedja av arbetsflöden som startar varandra när den skulle gå tillbaka till ett arbetsflöde som redan finns i den, eller gå djupare än 10 arbetsflöden. Blocket **Kör ett annat arbetsflöde** tar då sin utgång **Fel**, och felet visar kedjan.

Om du verkligen behöver en lång kedja (som ett jobb som bearbetar ett element per körning) är det oftast enklare att loopa inne i ett enda arbetsflöde med **Kör egen JavaScript**.

## När arbetsflöden inte är rätt verktyg

Några fall där du bör välja något annat:

- **Tunga beräkningar eller stora datamängder** — arbetsflöden är gjorda för lätt sammanlänkningsarbete, inte sifferknäckning. Kör tungt arbete i din egen infrastruktur och låt ett arbetsflöde sätta i gång det.
- **Långvarig aktiv beräkning** — en körning har 2 minuter som standard. För en passiv paus som ”gör A, vänta två timmar, gör B” använder du komponenten **Paus**; den lägger körningen åt sidan och återupptar den senare utan att uppta en worker.
- **Incidenthantering steg för steg med människor inblandade** — det är vad [Runbooks](/docs/runbooks/index) är till för. Arbetsflöden är till för automatisering utan tillsyn.

## Nästa steg

:::cards
- [Översikt över arbetsflöden](/docs/workflows/index): Den stora bilden, och ett första arbetsflöde från början till slut.
- [Komponenter](/docs/workflows/components): Vad varje block behöver, returnerar och får nå.
- [Runbooks](/docs/runbooks/index): När människor behöver fatta besluten längs vägen.
:::
