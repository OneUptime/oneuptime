# Projektinställningar

Projektinställningar innehåller det som gäller för hela projektet: namnet, verktygen det är anslutet till, nycklarna, hur personer loggar in, faktureringen och granskningsspåret. Det mesta ställer du in en gång och återvänder sällan till. Den här sidan är en karta över det och täcker de inställningar som inte har en egen sida: projektets detaljer, etiketter och borttagning av projektet.

:::cards
- [Hitta en inställning](#hitta-en-inställning): Vad varje avsnitt i sidomenyn innehåller.
- [Projektets detaljer](#projektets-detaljer): Namnet, ID:t och supportåtkomst.
- [Unika namn](#unika-namn): Om två poster av samma slag får dela namn.
- [Produkter](#produkter): Produkterna som det här projektet visar, och de som det döljer.
- [Etiketter](#etiketter): Taggar för resurser, behörigheter och regler.
- [Ta bort projektet](#ta-bort-projektet): Vad det kräver och vad som försvinner med det.
:::

## Öppna projektinställningar

Gå till **Produkter → Inställningar → Projektinställningar**. Sidomenyn grupperar sidorna i avsnitt, och bara **Grundläggande** är öppet från början: klicka på ett avsnitts rubrik för att öppna det. Ett avsnitt öppnas av sig självt på varje sida i det.

```mermaid title="Vad projektinställningar innehåller"
flowchart LR
    settings["Projektinställningar"] --> project["Projektet: detaljer,<br/>etiketter, importer"]
    settings --> connect["Det det ansluter till:<br/>chatt, telemetri, AI"]
    settings --> access["Vem som kommer in:<br/>nycklar, domäner,<br/>inloggning"]
    settings --> records["Pengar och spår:<br/>fakturering, granskning"]
```

## Innan du börjar

- **En roll som kan ändra projektet.** Projektägare och Projektadministratörer ändrar de flesta av de här inställningarna. Fakturering, aviseringskanaler och borttagning av projektet kräver mer, som varje avsnitt anger.
- **I OneUptime Cloud: planen som innehåller en inställning.** Vissa inställningar kräver en plan: se [Inställningar som kräver en plan](/docs/configuration/billing#inställningar-som-kräver-en-plan).

## Hitta en inställning

| Avsnitt | Sidor | Läs mer |
| --- | --- | --- |
| **Grundläggande** | **Projekt**, **Produkter**, **Etiketter**, **Anslut datakällor**, **Introduktion av medlemmar** | [Projektets detaljer](#projektets-detaljer), [Unika namn](#unika-namn), [Produkter](#produkter), [Etiketter](#etiketter) |
| **Arbetsyta** | **Slack**, **Microsoft Teams**, **Mattermost**, **Matrix**, **Aviseringsregler**, **Videosamtal** | [Slack](/docs/workspace-connections/slack), [Microsoft Teams](/docs/workspace-connections/microsoft-teams), [Mattermost](/docs/workspace-connections/mattermost), [Matrix](/docs/workspace-connections/matrix), [Videosamtal](/docs/workspace-connections/video-calls) |
| **Telemetri och APM** | **Intagningsnycklar**, **Datalagring**, **Integritet och rensning**, **Användning** | [Intagningsnycklar](/docs/telemetry/ingestion-keys), [Datalagring](/docs/telemetry/data-retention), [Drop-filter och scrub-regler](/docs/telemetry/drop-filters-and-scrub-rules), [Telemetrianvändning](/docs/telemetry/usage) |
| **Aviseringar** | **Aviseringskanaler**, **Aviseringsloggar**, **Mobilappar** | [Aviseringar](#aviseringar) |
| **AI** | **AI-funktioner**, **LLM-leverantörer**, **AI-krediter**, **MCP-server**, **Externa MCP-servrar**, **AI-resultat**, **AI-aktivitet** | [LLM-leverantörer](/docs/ai/llm-provider), [Externa MCP-servrar](/docs/ai/external-mcp-servers), [MCP-server](/docs/ai/mcp-server), [AI SRE](/docs/ai/ai-sre#kostnadskontroll) |
| **Avancerad** | **Domäner**, **API-nycklar**, **Importera från ett annat verktyg** | [Egna domäner](/docs/status-pages/branding-and-domains#anpassade-domäner), [API-nycklar](/docs/permissions/index#api-nycklar), [Byt från Opsgenie](/docs/moving-to-oneuptime/opsgenie) och de andra flyttguiderna |
| **Fakturering och fakturor** | **Fakturering**, **Fakturor** | [Fakturering och användning](/docs/configuration/billing) |
| **Säkerhet** | **SSO**, **SCIM**, **Granskningsloggar** | [SSO](/docs/identity/sso), [SCIM](/docs/identity/scim), [Granskningsloggar](/docs/configuration/audit-logs), [Export av granskningslogg](/docs/configuration/audit-log-export) |
| **Farozon** | **Ta bort projekt** | [Ta bort projektet](#ta-bort-projektet) |

**Fakturering och fakturor** och **AI-krediter** finns bara i OneUptime Cloud: en självhostad installation har ingen fakturering.

## Projektets detaljer

**Projektinställningar → Grundläggande → Projekt** har projektets kort: **Projektdetaljer**, **Unika namn** och, i OneUptime Cloud, **Åtkomst för kundsupport**.

**Projektdetaljer** visar projektets namn och ID:

- **Projektnamn**: klicka på **Redigera Projekt** för att byta namn på projektet. Ett namn har minst 2 tecken. Att byta namn kräver en Projektägare eller behörighet att redigera projektet eller hantera fakturering.
- **Projekt-ID**: kopiera det till API:et, CLI:t och Terraform, eller när du skriver till supporten.
- **Data Residency**: i OneUptime Cloud, var ditt projekts data ska ligga, när OneUptime har registrerat det. Bara OneUptime anger det.

**Åtkomst för kundsupport** avgör i OneUptime Cloud om OneUptimes supportteam får öppna projektet. Slå på **Ge OneUptimes support åtkomst till det här projektet** när du vill ha hjälp: OneUptime frågar först, eftersom supporten då kan se och ändra allt i projektet, och du klickar på **Släpp in support**. Stäng av det när de är klara: det sparas direkt. Projektägare och Projektadministratörer ändrar det.

## Unika namn

**Unika namn**, under **Projektinställningar → Grundläggande → Projekt**, avgör om två poster av samma slag får dela namn i projektet. Så länge **Kräv unika namn** är påslaget avvisar OneUptime ett namn som en annan post av samma slag redan har, oavsett om det skrivs här, skickas via API:t eller anges i Terraform, och oavsett versaler och mellanslag: `API Health Check` och `api health check` är ett namn. Brytaren sparar när du slår om den. Projektägare och Projektadministratörer ändrar det.

Den är påslagen i ett nytt projekt. Ett projekt som fanns sedan tidigare behåller den avslagen, eftersom projektets API-klienter och Terraform-konfigurationer kan räkna med namn som upprepas: slå på den när du är redo.

Under brytaren listar kortet varje namn som projektet redan har mer än en gång, slag för slag, med en länk till varje post och dagen den skapades. En OpenStack-budget öppnas på sitt molns sida **Utgifter**, och en sammanfattning för en arbetsyta på fliken **Sammanfattning** på dess Slack-, Microsoft Teams-, Mattermost- eller Matrix-sida. AI-agenter har ingen sida i instrumentpanelen, så kortet nämner dem utan länk och säger det. Att slå på brytaren avvisar inget som redan finns: de posterna fortsätter att fungera tills någon byter namn på dem, och bara en ny post eller ett namnbyte behöver ett eget namn. Att spara en post med sitt eget namn igen, oavsett versaler, är inget namnbyte.

Listan för varje slag märker också de posterna, med **Samma namn som en annan post av typen monitor** (eller mall, nyckel och så vidare) och dagen var och en skapades, och säger ovanför listan hur många de är. En lista märker bara de poster som du kan öppna.

Vad brytaren än säger varnar ett formulär medan du skriver ett namn som en annan post av samma slag redan har, och länkar till den posten. Så länge brytaren är påslagen säger varningen också att det skulle avvisas att spara.

Brytaren gäller de slag som du namnger och väljer efter namn: monitorer, monitorgrupper, sonder, SLO:er, mallarna för incidenter, larm, underhåll och statussidor, API-nycklar, intagningsnycklar, anpassade roller, LLM-leverantörer, pipelines, budgetar och anslutningar. Händelser och registreringar av det som hänt upprepar sina namn med avsikt och lämnas utanför: incidenter, larm, episoder, underhållshändelser och meddelanden på statussidor, och detsamma gäller det som OneUptime upptäcker, som värdar och poddar. Team, etiketter, jourpolicyer, jourscheman, statussidor, arbetsflöden och några andra slag har ett eget namn i varje projekt, vad brytaren än säger.

När OneUptime namnger en post åt dig, som en monitor skapad från en rekommendation eller en importerad, och namnet är upptaget, lägger det till en siffra i stället för att avvisa det: `API Health Check 2`.

## Produkter

**Projektinställningar → Grundläggande → Produkter** väljer de produkter som det här projektet visar i menyn **Produkter**, på Hem och i Söks lista. Varje produkt har en brytare som sparar när du slår om den: på visar produkten. Användare, Team och Projektinställningar visas alltid, och **Visa alla produkter** visar alla igen.

En dold produkt är inte avstängd. Den flyttas till **Fler produkter**, den sista raden i menyn **Produkter**: Sök hittar den fortfarande, dess sidor och API fungerar, och dess data fortsätter att komma in. Den som har fäst den behåller sin fästning.

På en självhostad server kan en huvudadministratör också stänga av en produkt för alla projekt, under **Inställningar → Produkter** i Admin Dashboard (se [Kör bara det du behöver](/docs/installation/docker-compose#kör-bara-det-du-behöver)). En sådan produkt har ingen brytare här: den visar **Avstängd på den här servern** och vem som kan slå på den.

Varje produkt visas tills någon döljer den här. Ingen produkt döljs av sig själv: det som en Projektägare eller Projektadministratör sade på Hem att projektet ska användas till ställer bara in de första stegen där, och en produkt som inte är konfigurerad ännu stannar på sin plats i menyn.

Varje produkt säger vad den är för det här projektet: **Används**, **Inte konfigurerad** eller, i OneUptime Cloud, den plan den behöver. När en dold produkt börjar ta emot data säger Hem det till Projektägare och Projektadministratörer och erbjuder **Visa den** eller **Behåll dold**.

Projektägare, Projektadministratörer och alla som får redigera projektet ändrar den; alla andra i projektet kan se den.

Under **Monitorer** lägger brytaren **Monitorgrupper** till monitorgrupper i menyn Monitorer. Den är avstängd i ett nytt projekt, sparas när du slår om den, och att stänga av den tar inte bort någon grupp. Att ändra den kräver rollen Projektägare, eller en anpassad roll med behörigheten Edit Project eller Manage Billing. Se [Monitorgrupper](/docs/monitor/monitor-groups).

## Etiketter

Etiketter är taggar som du sätter på monitorer, incidenter, statussidor och andra resurser. De filtrerar och grupperar listor, och de begränsar hur långt ett teams behörigheter och projektets regler når.

:::steps
### Öppna etiketter

Gå till **Projektinställningar → Grundläggande → Etiketter**.

### Skapa en etikett

Klicka på **Skapa Etikett**. Ge den ett **Namn** och, om du vill, en **Beskrivning**. **Etikettfärg** är redan vald, en färg som ingen etikett på sidan använder ännu: välj en annan om du föredrar det. Klicka på **Skapa Etikett** för att spara den.
:::

I OneUptime Cloud kräver det Growth-planen att skapa och ändra etiketter. Se [Etiketter](/docs/permissions/index#etiketter) för hur etiketter begränsar behörigheter, och [Etikett- och ägarregler](/docs/configuration/label-and-owner-rules) för att sätta etiketter på resurser när de skapas.

I en lista visas en posts etiketter under varandra; är de fler än fyra visas de tre första med en länk till resten. Överallt där etiketter listas (i listor, på en posts sida och i varje etikettväljare) står de i naturlig ordning: etiketter vars namn börjar med en siffra kommer först, i ordning efter talet (`2. Team` före `10. Owner`), sedan de övriga i bokstavsordning, oavsett versaler och gemener. Vill du bestämma ordningen på dina etiketter börjar du namnen med en siffra, som `1. Category` och `2. Subcategory`.

### Arkivera en etikett

För att fasa ut en etikett arkiverar du den från radens meny **⋯** i stället för att ta bort den. Allt som har etiketten behåller den, och du kan fortfarande filtrera på den, men ingen kan lägga till den på något igen: Varje etikettväljare utelämnar den, och API:et, Terraform och MCP avvisar den. Dialogen listar de regler och behörigheter som är inställda på att använda etiketten, och som fortsätter att använda den tills du ändrar dem. Arkiverade etiketter listas för sig, i det hopfällda avsnittet **Arkiverade etiketter**, där **Avarkivera** återställer en. **Ta bort** listar först allt som etiketten skulle tas bort från och erbjuder **Arkivera i stället**.

**Används av**, i menyn på en etiketts rad, räknar posterna av varje slag som har etiketten, och öppnar dem en sida i taget. Poster du inte får öppna räknas men namnges inte.

En etikett som har samma namn som en annan etikett, från tiden innan namn behövde skilja sig åt, märks med **Samma namn som en annan etikett**, och listan visar hur många det är: jämför med **Används av** var var och en används, och byt sedan namn på den ena med **Byt namn** på dess rad.

## Aviseringar

**Projektinställningar → Aviseringar** innehåller hur projektet skickar aviseringar:

- **Aviseringskanaler**: kortet **Aviseringskanaler** slår på eller av SMS, telefonsamtal, WhatsApp och Telegram för projektet. Alla fyra är avstängda från början. En Projektägare, en **Faktureringsadministratör** eller någon med **Manage Billing** slår på dem. Sidan innehåller också, hopfällda under **Fler inställningar**, hur medlemmar larmas som standard, i **Standardordning för nya medlemmar** och **Telefon för personer i jour** (se [Standardordningen](/docs/notifications/on-call-rules#standardordningen)), om joursamtal skiljer röstbrevlådan från en person, i **Röstbrevlåda vid joursamtal** (se [Röstbrevlåda vid joursamtal](/docs/self-hosted/twilio-integration#röstbrevlåda-vid-joursamtal)), vad joursamtal säger i stället för titeln, i **Meddelande för samtal** (se [Vad ett samtal säger](/docs/notifications/on-call-rules#vad-ett-samtal-säger)), projektets egna e-postservrar i **Anpassade SMTP-konfigurationer** (se [SMTP](/docs/emails/smtp)) och dess eget Twilio-konto (se [Twilio-integration](/docs/self-hosted/twilio-integration)). I OneUptime Cloud innehåller den saldot som de här meddelandena betalas från: se [Förbetalda saldon](/docs/configuration/billing#förbetalda-saldon).
- **Aviseringsloggar**: varje avisering som projektet har skickat, med en flik per kanal: **E-post**, **SMS**, **WhatsApp**, **Telegram**, **Webhook**, **Samtal**, **Push** och **Arbetsyta**. Fliken **Webhook** behåller bara schemat och värden i varje adress: resten är webhookens hemlighet. Vad varje status betyder: [Aviseringsloggar](/docs/notifications/notification-logs).
- **Mobilappar**: var du hämtar apparna för iOS och Android. Se [Appar – Översikt](/docs/mobile-desktop-apps/index).

## Ta bort projektet

Att ta bort ett projekt tar bort allt i det, för alla medlemmar: monitorer, incidenter, statussidor och jourinställningar direkt, telemetrin inom ett dygn. Ingenting tar tillbaka det.

:::steps
### Öppna farozonen

Gå till **Projektinställningar → Farozon → Ta bort projekt**.

### Klicka på Ta bort Projekt

Klicka på **Ta bort Projekt**. En dialog ber dig bekräfta.

### Skriv projektets namn

Skriv namnet exakt som det är. **Ta bort Projekt** förblir låst tills du gör det. I OneUptime Cloud frågar dialogen också varför du lämnar oss: svaret är valfritt.

### Bekräfta

Klicka på **Ta bort Projekt**. OneUptime tar bort projektet och tar ut dig ur det.
:::

> [!CAUTION]
> Att ta bort projektet kan inte ångras. Det kräver en Projektägare eller behörighet att ta bort projektet.

I OneUptime Cloud säger du upp ett projekts plan genom att ta bort projektet: faktureringen upphör när projektet har tagits bort. Ett projekt som faktureras via en molnmarknadsplats får en sista debitering för sin användning, och köpet på marknadsplatsen förblir aktivt tills du säger upp det där.

## Felsökning

:::details Ett avsnitt i sidomenyn verkar saknas
Alla avsnitt utom **Grundläggande** är hopfällda från början. Klicka på avsnittets rubrik för att öppna det. På en självhostad installation finns varken avsnittet **Fakturering och fakturor** eller sidan **AI-krediter**.
:::

:::details Redigera Projekt är låst
Att byta namn kräver en Projektägare eller behörighet att redigera projektet eller hantera fakturering. Den låsta knappen nämner behörigheten du saknar.
:::

:::details Ta bort Projekt förblir låst i dialogen
Skriv projektets namn exakt som dialogen visar det: stora och små bokstäver räknas.
:::

:::details Ett namn avvisas eftersom projektet kräver unika namn
En annan post av samma slag har namnet, oavsett versaler och mellanslag. Välj ett annat namn, eller byt namn på den andra posten först: **Unika namn**, under **Projektinställningar → Grundläggande → Projekt**, listar de namn som projektet har mer än en gång, med en länk till varje post. Om bara en arkiverad post har namnet, avarkivera den posten eller välj ett annat namn.
:::

## Nästa steg

:::cards
- [Bjud in personer](/docs/permissions/inviting-people): Få in ditt team i projektet.
- [Fakturering och användning](/docs/configuration/billing): Din plan, betalningsmetoder, fakturor och användning.
- [Granskningsloggar](/docs/configuration/audit-logs): Se vem som ändrade vad i projektet.
- [SSO](/docs/identity/sso): Låt personer logga in med din identitetsleverantör.
:::
