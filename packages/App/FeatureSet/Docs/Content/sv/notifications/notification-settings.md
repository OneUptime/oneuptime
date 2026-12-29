# Aviseringsinställningar

Aviseringsinställningar avgör vilka uppdateringar som når dig om det du äger, som en incident, en övervakning eller en statussida, och om dina egna jourpass, och via vilka kanaler. De larmar dig aldrig: att larma är dina jourreglers uppgift. Du ställer in dem under **Användarinställningar → Aviseringsinställningar**, med en brytare per händelse och kanal.

:::cards
- [Så fungerar inställningarna](#så-fungerar-inställningarna): En brytare per händelse och kanal, skickad till varje verifierad metod.
- [Ändra en inställning](#ändra-en-inställning): Tre klick, sparat direkt.
- [Vad som är påslaget för en ny medlem](#vad-som-är-påslaget-för-en-ny-medlem): Standardinställningarna, flik för flik.
- [Färre e-postmeddelanden](#färre-e-postmeddelanden): Samla ihop skurarna, eller skippa rutinmejlen.
:::

## Så fungerar inställningarna

```mermaid title="En uppdatering om något du äger, och vart den går"
flowchart TB
    event["En uppdatering, som en<br/>anteckning på din<br/>incident"] --> setting["Din inställning<br/>för den händelsen"]
    setting -->|"e-post på"| emails["Varje verifierad<br/>e-postadress"]
    setting -->|"allt av"| nothing["Ingenting skickas"]
```

- Varje rad är en händelse, och varje kolumn en kanal: E-post, SMS, Samtal, Push, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost och Webhook. Slack, Microsoft Teams och Mattermost är bara kolumner när projektet har anslutit dem. En kanal som du inte har konfigurerat än är ingen kolumn: den står ovanför flikarna under **Kanaler som inte är konfigurerade än**, som en länk för att konfigurera den.
- WhatsApp levererar bara meddelanden som Meta har godkänt, och OneUptime har sådana för uppdateringar om incidenter, larm, episoder, monitorer, sonder, AI-agenter, statussidor, underhållshändelser och de flesta jourpass. Andra uppdateringar, som en SLO:s status, ett missat samtal, ett säkerhetsärende eller att bli ägare av en tjänst, har ingen WhatsApp-brytare, och deras kort säger att WhatsApp inte är tillgängligt. De når dig via dina andra kanaler.
- En kanal som är påslagen skickar till varje verifierad metod du har på den i det här projektet, inte bara till en.
- En kanal som är påslagen utan någon verifierad metod bakom sig skickar ingenting. Dess kolumn visar **Konfigurera** under namnet, och dess reglage kan bara stängas av. **Your setup checklist** säger det också, under **Staying informed**.
- En uppdatering går till sakens ägare: personerna som är angivna som ägare, och medlemmarna i dess ägarteam. Har en sak inga ägare går den i stället till Projektägare. Den som jourlarmet för en ny incident, ett nytt larm eller en ny episod redan har nått får inget nytt besked om att den har skapats. En händelse om att ha lagts till som ägare går bara till personen som lades till. Om OneUptime stannar medan det skickar en uppdatering till en saks ägare får de personer det ännu inte hade nått den när OneUptime är tillbaka, några minuter försenad, och ingen får den två gånger. Flödet för en incident, ett larm, en episod eller en underhållshändelse nämner under **Visa ägare** ägarna en uppdatering nådde och dem den inte nådde, med skälet, till exempel att uppdateringen är avslagen i deras inställningar.
- Säkerhetsärenden har inga ägare. Ett nytt ärende går till alla som kan se projektets ärenden, från den prioritet som var och en av dem väljer, och ett tilldelat ärende till dem som det är tilldelat. Se [Säkerhetsärenden](/docs/telemetry/security-cases#aviseringar).
- Varje e-postmeddelande till ägare slutar med en länk, "Manage notification preferences", tillbaka till den här sidan.

## Ändra en inställning

:::steps
### Öppna dina inställningar

Gå till **Användarinställningar → Aviseringsinställningar**. Flikarna är **Incidenter**, **Larm**, **Övervakning**, **Statussidor**, **Schemalagt underhåll**, **Jour** och **Säkerhet**.

### Hitta händelsen

Varje flik har ett eller flera kort, som **Incidentepisoder** på fliken **Incidenter**. Varje rad är en händelse, med en rad text som säger när den skickas. Ovanför korten säger fliken hur många av dess händelser du får höra om, och via vilka kanaler.

### Klicka på en kanal

Klicka på en kanals reglage för att slå på den, och igen för att stänga av den. Ett korts första rad, **Alla händelser**, slår på eller stänger av en kanal för varje händelse på kortet. Varje ändring sparas direkt, och kortet visar **Sparad**.
:::

## Vad som är påslaget för en ny medlem

När du går med i ett projekt är de här händelserna påslagna, via e-post. Allt annat börjar avstängt och skickar ingenting förrän du slår på en kanal.

| Flik | Påslagna via e-post | Avstängda tills du slår på dem |
| --- | --- | --- |
| **Incidenter** | **Incident skapad**, **Incidenttillstånd ändrat**, **Påminnelse om incident**, **Incidentens SLA överskridet**, **Incidentepisod skapad**, **Tillstånd för incidentepisod ändrat**, **Incident tillagd i incidentepisod**, och även via push: **Nämnd i en efteranalys** | **Incidentanteckning publicerad**, **Tillagd som ägare av incident**, **Tilldelad till en incident**, **Anteckning för incidentepisod publicerad**, **Tillagd som ägare av incidentepisod** |
| **Larm** | **Larm skapat**, **Larmtillstånd ändrades**, **Påminnelse om larm**, **Larmepisod skapad**, **Tillstånd för larmepisod ändrades**, **Larm tillagt i larmepisod** | **Larmanteckning publicerad**, **Tillagd som ägare av larm**, **Anteckning för larmepisod publicerad**, **Tillagd som ägare av larmepisod** |
| **Övervakning** | **Sondstatus ändrad för din övervakning**, **Övervakningen har inga aktiva sonder**, **SLO-status ändrad**, **Tillagd som SLO-ägare**, **Undantag tilldelat mig**, **Sondstatus ändrad**, **Sond en huvudversion efter**, **Tillagd som ägare av sond**, **Tillagd som ägare av tabell**, **Tillagd som ägare av pipeline**, **Tillagd som ägare av tjänst eller infrastruktur**, **Molnbudget passerar en tröskel**, **Tillagd som ägare av instrumentpanel**, **Tillagd som ägare av arbetsflöde**, **Arbetsflöde misslyckas**, **Tillagd som ägare av runbook**, **Tillagd som ägare av monitorgrupp**, **Tillagd som ägare av Runner**, **Runbook-agentens status ändrades**, **XCP-ng-API-token upphör snart att gälla** | **Övervakning skapad**, **Övervakningsstatus ändrad**, **Tillagd som ägare av övervakning**, **Status för AI-agent ändrades**, **Tillagd som ägare av AI-agent**, **Molnkostnadsrapport** |
| **Statussidor** | **Min offentliga anteckning godkänd eller avvisad**, och även via push: **Offentlig anteckning väntar på mitt godkännande** | **Statussida skapad**, **Statussidemeddelande publicerat**, **Tillagd som ägare av statussida** |
| **Schemalagt underhåll** | **Påminnelse om underhåll** | **Underhållshändelse skapad**, **Underhållstillstånd ändrat**, **Underhållsanteckning publicerad**, **Tillagd som ägare av underhåll** |
| **Jour** | **Du går på jour**, **Du är näst på tur i jouren**, **Du går av jour**, **Tillagd i jourpolicy**, **Borttagen från jourpolicy**, **Missat samtal**, **Tillagd som ägare av jourpolicy**, **Tillagd som ägare av jourschema**, **Tillagd som ägare av inkommande samtalspolicy**, och även via push: **Innan mitt jourpass börjar**, **Mitt kommande jourpass tilldelas någon annan** | Inga |
| **Säkerhet** | **Tillagd som ägare av datalager**, och även via push: **Nytt säkerhetsärende** (ärenden med High och Critical), **Säkerhetsärende tilldelat mig**, **Playbook-steg väntar på mitt godkännande**, **Svarsmål för säkerhetsärende**, **Uppgift i säkerhetsärende tilldelad mig**, **Steg i säkerhetsärende håller inte längre**, **OneUptime AI lämnade över ett säkerhetsärende till personer**, **En hunt hittade säkerhetshändelser** | Inga |

> [!IMPORTANT]
> **Övervakningsstatus ändrad** börjar avstängd. För att få veta när en övervakning du äger går ned eller kommer tillbaka slår du på den på fliken **Övervakning**.

**Tillagd som ägare av tjänst eller infrastruktur**, på kortet **Tjänster och infrastruktur**, är en enda brytare för varje tjänst, RUM-applikation, databas, kö, värd, kluster, molnresurs och annan infrastruktur som du blir ägare av. Meddelandet säger vilken det är.

**Tillagd som ägare av monitorgrupp**, på kortet **Monitorer**, och **Tillagd som ägare av Runner**, på kortet **Instrumentpaneler och automatisering**, talar om när någon lägger till dig som ägare av en monitorgrupp eller en Runner.

**Runbook-agentens status ändrades**, på kortet **Instrumentpaneler och automatisering**, talar om en gång när en Runner som du äger går offline, efter 5 minuter utan heartbeat, och en gång när den är tillbaka. En Runner som gång på gång faller bort och kommer tillbaka talar om det en gång, inte varje gång. En Runner utan ägare talar om det för Projektägarna. Efter att OneUptime självt har varit nere får Runners 5 minuter på sig att ansluta igen innan någon rapporteras som offline.

**Arbetsflöde misslyckas**, på kortet **Instrumentpaneler och automatisering**, talar om en gång när ett arbetsflöde som du äger börjar misslyckas, och en gång när det fungerar igen. Ett arbetsflöde som misslyckas då och då talar om det en gång, inte varje gång. Ett arbetsflöde utan ägare talar om det för Projektägarna. Se [Få veta när ett arbetsflöde misslyckas](/docs/workflows/runs-and-logs#få-veta-när-ett-arbetsflöde-misslyckas).

**Sond en huvudversion efter**, på kortet **Sonder**, talar om en gång när en anpassad sond som du äger hamnar en huvudversion eller mer efter OneUptime, med det den saknar tills den uppdateras. En sond utan ägare meddelar Projektägarna.

## Dina jourpass

Fliken **Jour** handlar om dig och om de jourposter du äger:

- **Du går på jour**, **Du är näst på tur i jouren** och **Du går av jour** följer dina turer i jourschemana du är med i. På ett lager med aktiva tider följer de turen, inte varje fönster i den: du går på jour när dess första fönster börjar och av jour när det sista slutar. Vill du få besked före varje fönster använder du **Innan mitt jourpass börjar**.
- **Tillagd i jourpolicy** och **Borttagen från jourpolicy** berättar när en jourpolicy börjar eller slutar larma dig: när en av dess eskaleringsregler nämner dig eller slutar nämna dig, när du går med i projektet, och när du går med i eller lämnar ett team som en av dess regler nämner. Att gå med eller lämna berättar det en gång per policy, med varje regel i den som ändrats. Att tas bort från en regel eller lämna ett team berättar det bara om inget annat i den policyn larmar dig två minuter senare, så om du flyttas till en annan regel eller ett annat team får du bara höra om det nya. Inget skickas innan du går med i ett projekt, eller när du tas bort från ett.
- **Innan mitt jourpass börjar** skickar påminnelser före dina jourpass (1 dag före som standard), vid de tider du väljer direkt under den eller under **Användarinställningar → Profil och kalender → Kalenderflöde**, och **Mitt kommande jourpass tilldelas någon annan** berättar när någon annan täcker ett jourpass som du har påmints om. Se [Kalenderflöden](/docs/on-call/calendar-feeds#påminnelser-och-meddelanden-om-ny-tilldelning).
- **Missat samtal**, på kortet **Inkommande samtalspolicyer**, berättar för ägarna av en policy för inkommande samtal att någon som ringde inte nådde någon. Se [Policy för inkommande samtal](/docs/on-call/incoming-call-policy#missade-samtal).
- **Tillagd som ägare av jourpolicy**, **Tillagd som ägare av jourschema** och **Tillagd som ägare av inkommande samtalspolicy** berättar när du blir ägare av en av dem, genom en ägarregel eller av en person på dess sida Ägare.

## Säkerhetsärenden

Fliken **Säkerhet** handlar om de säkerhetsärenden du kan se:

- **Nytt säkerhetsärende** har en prioritet under sitt namn: den lägsta prioritet ett ärende ska ha för att du ska aviseras. Den är **Hög och högre** om du inte väljer **Endast Kritisk**, **Medel och högre**, **Låg och högre** eller **Alla ärenden**.
- **Säkerhetsärende tilldelat mig** följer ärendena som tilldelas dig och de team du tillhör.
- **Playbook-steg väntar på mitt godkännande** ber dig godkänna eller avvisa ett playbook-steg i ett ärende där du får godkänna steg.

Se [Säkerhetsärenden](/docs/telemetry/security-cases#aviseringar).

## Godkännande av offentliga anteckningar

Kortet **Godkännande av offentliga anteckningar** på fliken **Statussidor** gäller offentliga anteckningar som väntar på godkännande innan de publiceras, i ett projekt som kräver det:

- **Offentlig anteckning väntar på mitt godkännande** berättar att en offentlig anteckning, eller en redigering av en, väntar på ett steg som du godkänner, med namn eller genom ett team. Du tillfrågas inte om en anteckning som du själv har skickat, eller om ett steg efter ett som du har godkänt. Du tillfrågas om varje steg en gång: när anteckningen når det, eller när du blir en av dess godkännare medan anteckningen väntar, eftersom godkännandestegen ändrades eller du gick med i ett team som ett steg nämner. Den är påslagen från början via e-post och push, och **Email Rollup** håller aldrig tillbaka den: kunderna som anteckningen är skriven för väntar på den.
- **Min offentliga anteckning godkänd eller avvisad** berättar att en anteckning som du skickade för godkännande har godkänts och publicerats, eller avvisats, med skälet. Den är påslagen från början via e-post.

Se [Godkännande av offentliga anteckningar](/docs/incidents/notes-owners-and-feed#godkännande-av-offentliga-anteckningar).

## Färre e-postmeddelanden

De här brytarna avgör vilka uppdateringar som når dig, inte hur många e-postmeddelanden de blir. **Användarinställningar → E-postinställningar** har två kort för det, båda bara för dig, i det här projektet:

- **Email Rollup** samlar en skur av uppdateringar i ett enda e-postmeddelande: de första kommer fortfarande en i taget, resten tillsammans några minuter senare.
- **Fewer routine emails** stänger med **Reduce routine emails** av e-posten om anteckningar, nya ägare, nya övervakningar och statussidor, tillägg i episoder och ändringar i jourpolicyer.

Se [Aviseringssammanfattning](/docs/emails/notification-rollup).

## Felsökning

:::details En brytare är påslagen, men ingenting kommer fram
Kontrollera att du har en verifierad metod på den kanalen under **Användarinställningar → Aviseringsmetoder**. För SMS, samtal, WhatsApp och Telegram måste projektet också ha slagit på kanalen.
:::

:::details Det finns ingen WhatsApp-brytare för en uppdatering
WhatsApp levererar bara meddelanden som Meta har godkänt, och OneUptime har inget för den uppdateringen, så dess kort säger att WhatsApp inte är tillgängligt. Välj en annan kanal för den, som SMS eller Push.
:::

:::details Jag äger en övervakning, men får aldrig veta när den går ned
**Övervakningsstatus ändrad** börjar avstängd. Slå på en kanal för den, på fliken **Övervakning**.
:::

:::details Jag får fortfarande e-post efter att ha stängt av allt
Larm följer dina jourregler, inte de här brytarna, och e-post om inloggning, säkerhet och fakturering är inte uppdateringar om saker. Varje projekt har egna inställningar, så kontrollera projektet som e-postmeddelandet kom från. Se [Så når man mig](/docs/notifications/on-call-rules).
:::

## Nästa steg

:::cards
- [Aviseringsmetoder](/docs/notifications/notification-methods): Lägg till metoderna som dina inställningar skickar till.
- [Så når man mig](/docs/notifications/on-call-rules): Bestäm hur ett larm når dig.
- [Aviseringssammanfattning](/docs/emails/notification-rollup): Färre, fylligare e-postmeddelanden under en skur.
- [Så når OneUptime dig](/docs/notifications/index): Hur metoder, regler och inställningar hänger ihop.
:::
