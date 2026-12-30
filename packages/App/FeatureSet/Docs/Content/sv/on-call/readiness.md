# Beredskap och rapporter

Beredskap besvarar en fråga innan en incident gör det: om något utlöstes just nu, skulle då alla som dina jourpolicyer larmar faktiskt nås? Sidan listar varje mottagare i projektet, säger vem som är klar och vem som inte är det, och låter dig påminna personer om att slutföra sina inställningar. Rapporten **Användarens jourtid** visar sedan hur länge varje person hade jour.

:::cards
- [Så avgörs en status](#så-avgörs-en-status): Klar, Behöver konfigureras eller Onåbar, och varför.
- [Sidan Beredskap](#sidan-beredskap): Varje mottagare i projektet, i en lista.
- [Påminn personer om att slutföra inställningarna](#påminn-personer-om-att-slutföra-inställningarna): Ett e-postmeddelande som säger vad som saknas.
- [Använd standardordningen](#använd-standardordningen): Projektets standardordning, för de personer du väljer.
- [Användarens jourtid](#användarens-jourtid): Hur länge varje person hade jour.
:::

## Så avgörs en status

```mermaid title="Så avgörs en mottagares status"
flowchart TB
    who["Någon som en policy<br/>kan larma"] --> member{"Medlem i<br/>projektet?"}
    member -->|"Nej"| unreachable["Onåbar"]
    member -->|"Ja"| usable{"En verifierad metod<br/>på en påslagen kanal?"}
    usable -->|"Nej"| unreachable
    usable -->|"Ja"| delivered{"Levererades deras<br/>senaste larm?"}
    delivered -->|"Inte på någon metod"| unreachable
    delivered -->|"Inte på en metod"| setup
    delivered -->|"Ja"| rules{"En fungerande regel för<br/>varje allvarlighetsgrad?"}
    rules -->|"Nej"| setup["Behöver konfigureras"]
    rules -->|"Ja"| ready["Klar"]
```

En mottagare är vem som helst som en jourpolicy kan larma: en person som nämns i en eskaleringsregel, en medlem i ett team som en regel larmar, någon i ett lager i ett schema som en regel larmar, och den som täcker upp i en användaråsidosättning som inte har tagit slut. Ett schema som ingen policy larmar lägger inte till någon.

| Status | Vad den betyder |
| --- | --- |
| **Klar** | Personen har en verifierad metod på en kanal som projektet har slagit på, och en fungerande regel för varje allvarlighetsgrad, på varje flik i sitt ”Så når man mig”. |
| **Behöver konfigureras** | Personen kan nås, men vissa allvarlighetsgrader saknar en regel som fungerar, eller de senaste larmen som skickades till en av personens metoder levererades inte. Raden räknar luckorna, eller säger **Inte levererat**. |
| **Onåbar** | Inget når personen: ingen verifierad metod, varje verifierad metod finns på en kanal som projektet har stängt av eller dess senaste larm levererades inte, eller personen är inte medlem i projektet. |

En lucka är en allvarlighetsgrad utan regel, på fliken för incidenter, incidentepisoder, larm eller larmepisoder. En allvarlighetsgrad är också en lucka så länge ingen av dess regler kan larma personen: varje regel går via en kanal som är avstängd, eller till en enhet som inte längre tar emot aviseringar. **Täckning** på personens rad nämner då kanalen och säger vem som kan slå på den. En sådan regel bredvid en som fungerar är ingen lucka. En regel som avsiktligt stänger av en allvarlighetsgrad är ingen lucka. En utlarmning som träffar en lucka når ändå personen på hens verifierade metoder, om inte projektet har stängt av den reservlösningen: se [När ingen regel matchar](/docs/notifications/index#när-ingen-regel-matchar).

Beredskap tittar också på vad som hände med de senaste larmen som skickades till varje nummer för SMS och WhatsApp. När de 3 senaste under de senaste 30 dagarna alla misslyckades av en orsak som gäller numret, till exempel Twilio-fel 30003 (telefonen är avstängd eller utom räckhåll), 30005 (numret är okänt) eller 21610 (personen svarade STOP), räknas det numret inte längre som att det når personen. **Täckning** på personens rad markerar det **Inte levererat** och säger varför, med felkoden. Larm skickas fortfarande till det, och nästa som levereras gör att det räknas igen. Ett fel som inte gäller numret, till exempel ett som gäller ditt Twilio-konto, räknas inte. Samtal och push-aviseringar bedöms inte på det här sättet.

E-postadresser bedöms på samma sätt, utifrån de e-postmeddelanden som studsade. När de 3 senaste som skickades till en adress under de senaste 30 dagarna alla studsade av en orsak som gäller adressen, till exempel SMTP-fel 550 5.1.1 (brevlådan finns inte) eller 550 5.2.1 (brevlådan är inaktiverad), räknas den adressen inte längre som att den når personen, och **Täckning** markerar den **Inte levererat**, med felkoden. Larm skickas fortfarande till den, och nästa som inte studsar gör att den räknas igen. En studs av någon annan orsak, till exempel ett e-postmeddelande som avvisats som spam, räknas inte. Bara serverns egen e-posttjänst rapporterar studsar, när den är konfigurerad för det: se [Läs studsar och spamklagomål](/docs/emails/email-providers#läs-studsar-och-spamklagomål). Om ett e-postmeddelande som skickats via ett projekts egen SMTP-server kommer aldrig någon rapport, så det räknas som levererat.

När projektet ber alla i jour om en telefonmetod, under **Telefon för personer i jour**, markeras en mottagare utan ett verifierat nummer för SMS, telefonsamtal eller WhatsApp också med **Ingen telefonmetod**, oavsett status, och Inställningarnas hälsa nämner hen. Ingen blir utelåst: ett larm når hen fortfarande på de metoder hen har.

Där en självhostad server skickar larm till ett nummer för SMS eller samtal som en administratör har lagt till innan det är verifierat, räknar Beredskap numret som en verifierad metod, och det gör även **Använd standardordning**: se [Verifiera teammedlemmarnas telefonnummer](/docs/self-hosted/twilio-integration#5-verifiera-teammedlemmarnas-telefonnummer).

## Sidan Beredskap

Öppna **Jour → Beredskap**. Kortet **Jourberedskap** listar alla som någon jourpolicy i projektet kan nå, med de som behöver något först. Alla i projektet kan öppna den.

Ovanför listan räknar rutorna **Mottagare**, **Klar**, **Behöver konfigureras** och **Onåbar**. Klicka på **Klar**, **Behöver konfigureras** eller **Onåbar** för att bara lista de mottagarna, och klicka igen för att lista alla.

| Kolumn | Vad den visar |
| --- | --- |
| **Mottagare** | Personen, med e-postadress. |
| **Status** | **Klar**, **Onåbar**, hur många luckor personen har, eller **Inte levererat**. |
| **Kanaler** | Ett segment per kanal: ifyllt för en verifierad metod, ihåligt för en som inte är verifierad än. |
| **Täckning** | Hur många allvarlighetsgrader som har en regel, på varje flik, av alla. |
| **Nås via** | Hur policyerna når personen: varje team som larmar personen via en eskaleringsregel, med sitt namn, eller **Direkt**, **Schema** eller **Åsidosättning**. |

**Täckning** på en rad visar personens aviseringsmetoder, varför hen har sin status och ett rutnät över varje allvarlighetsgrad med eller utan regel. Tratten filtrerar listan efter **Mottagare**, **Status**, **Team** eller **Nås via**. Svaret kan vara en minut gammalt: **Uppdatera** avgör det på nytt.

## Påminn personer om att slutföra inställningarna

Bara personen själv kan lägga till och verifiera sina aviseringsmetoder och regler, så lösningen är att be hen göra det.

:::steps
1. Markera mottagarna som ska påminnas på sidan Beredskap. En mottagare som är klar påminns bara när hen är markerad med **Ingen telefonmetod**: det finns inget annat att påminna om.
2. Klicka på **Skicka påminnelse om konfiguration**. Bekräftelsen nämner alla som är på väg att få ett e-postmeddelande.
3. Bekräfta. Varje person får ett e-postmeddelande som säger vad som saknas i hens egna inställningar, med en länk till sidan där det åtgärdas.
:::

En banner visar sedan hur många påminnelser som skickades, hoppades över eller misslyckades, och varför för varje som inte skickades. Ingen påminns mer än en gång per 24 timmar, och en omgång påminner högst 250 personer. För att skicka påminnelser krävs **Projektägare**, **Projektadministratör** eller **Jouradministratör**, eller **Edit On-Call Policy** i en anpassad roll.

## Använd standardordningen

När projektet har en standardordning (se [Standardordningen](/docs/notifications/on-call-rules#standardordningen)) kan du ge den till personer som redan har egna regler.

:::steps
1. Markera mottagarna på sidan Beredskap.
2. Klicka på **Använd standardordning**. Bekräftelsen visar ordningen och nämner alla som den ändrar.
3. Bekräfta. Varje persons regler för varje allvarlighetsgrad ersätts av ordningen, på de metoder som personen har verifierat.
:::

Ett sätt som någon inte har verifierat utelämnas, och personen behåller sina egna steg i stället; den som inte har verifierat något av ordningens sätt förblir som förut. En banner visar sedan för varje person vad som tillämpades eller varför inte, per kanal: ingens nummer eller adresser visas. Varje person vars regler ändrades får ett e-postmeddelande, och varje ändring finns i projektets granskningslogg. För att använda den krävs **Projektägare** eller **Projektadministratör**, eller **Edit User Notification Rules** i en anpassad roll.

## Beredskap på andra sidor

- På en policys **Översikt** listar **Mottagarnas beredskap** alla som den policyn kan larma och som behöver åtgärdas, och **Kontrollera igen** läser det igen. Din egen rad har en knapp till sidan som åtgärdar det; någon annans rad öppnar ett e-postmeddelande till personen i ditt eget e-postprogram, med åtgärden i.
- På en policys **Eskaleringsregler** säger en nivå det på sitt kort om inte alla dess mottagare kan larmas. Se [Eskaleringsöversikten](/docs/on-call/escalation-rules#eskaleringsöversikten).
- Under **Användare** öppnar du en medlem, och sedan **Beredskap** i avsnittet **Jour**: personens status, metoder och rutnät över täckning.
- För dina egna inställningar guidar **Användarinställningar → Checklista för konfiguration** dig igenom dem. Se [Checklistan för konfiguration](/docs/notifications/index#checklistan-för-konfiguration).
- Alla i en policy vars egen konfiguration inte är klar ser **Slutför inställningen av dina aviseringar** i klockan högst upp på varje sida, som öppnar deras checklista för konfiguration.

## Det veckovisa e-postmeddelandet om beredskap

En gång i veckan kontrollerar OneUptime varje projekt som har en jourpolicy. När någon där är **Onåbar** eller **Behöver konfigureras** får Projektägare ett e-postmeddelande som listar dem i grupper, vem som inte kan larmas alls, vem som kan nås med luckor och vem som kan nås men vars senaste larm till en metod inte levererades, upp till 20 namn i varje, med en länk till sidan Beredskap.

En vecka då alla är klara skickas inget, så e-postmeddelandet betyder alltid att något behöver åtgärdas. När någon inte kan larmas alls börjar ämnesraden med `[Action Required]`.

## Användarens jourtid

**Jour → Rapporter → Användarens jourtid** visar hur länge varje person hade jour, under en period du väljer: **Senaste månaden** till att börja med.

| Kolumn | Vad den visar |
| --- | --- |
| **Användare** | Personen. |
| **Tid som användaren var i jour** | Personens tid i jour under perioden, i timmar och minuter. |

Tiden registreras när personer går på och av jour: från det att ett schema som en regel larmar ger dem ett pass, eller de läggs till i en regel direkt eller via ett team, tills överlämningen eller tills de tas bort. Jourtid via två policyer samtidigt räknas en gång, och tid som fortfarande pågår räknas fram till nu.

**Tidslinje för jourscheman** och kalenderflödena visar tidigare pass så som rotationen är inställd i dag. Den här rapporten skrivs medan det händer, så använd den för rättvis fördelning och jourersättning.

> [!NOTE]
> I OneUptime Cloud kräver rapporten abonnemanget **Growth**, och tid som tog slut för mer än 200 dagar sedan tas bort. En egen installation behåller allt.

## Felsökning

:::details Någon kan inte nås men har ett verifierat telefonnummer
Personens metoder kan alla finnas på kanaler som projektet har stängt av: SMS, samtal, WhatsApp och Telegram är avstängda i ett nytt projekt. Se [Slå på en kanal för ditt projekt](/docs/notifications/notification-methods#slå-på-en-kanal-för-ditt-projekt).

Eller så levererades inte de senaste larmen som skickades till numret: **Täckning** på personens rad säger det då, med felkoden. Numret kan ha bytt ägare, telefonen kan vara avstängd, eller personen kan ha svarat STOP. Be personen kontrollera det under **Användarinställningar → Aviseringsmetoder**, eller lägga till en annan metod. Nästa larm som levereras till det gör att det räknas igen.
:::

:::details Någon saknas i listan
Listan innehåller bara personer som en jourpolicy kan larma. En teammedlem som inte har accepterat sin inbjudan, någon i ett schema som ingen policy larmar, och någon som täcker upp i en åsidosättning som har tagit slut finns inte med.
:::

:::details Ägarna får aldrig det veckovisa e-postmeddelandet
Det skickas bara en vecka då någon är **Onåbar** eller **Behöver konfigureras**, och bara till Projektägare.
:::

## Nästa steg

:::cards
- [Så når OneUptime dig](/docs/notifications/index): Metoderna, reglerna och reservlösningen bakom varje status.
- [Aviseringsmetoder](/docs/notifications/notification-methods): Lägg till och verifiera sätten som OneUptime når någon på.
- [Så når man mig](/docs/notifications/on-call-rules): Täpp till luckorna, allvarlighetsgrad för allvarlighetsgrad.
:::
