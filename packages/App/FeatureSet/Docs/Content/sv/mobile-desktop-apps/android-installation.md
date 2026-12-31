# Android-installation

Installera **OneUptime On-Call** på en Android-telefon eller -surfplatta, anslut appen till ditt OneUptime och logga in. Skicka sedan en testavisering till dig själv, och låt brådskande jourlarm ringa igenom tyst läge och Stör ej.

:::cards
- [Installera appen](#installera-appen): Från Google Play, eller APK-filen på en telefon utan Google Play.
- [Logga in](#logga-in): OneUptime Cloud eller ditt eget OneUptime, sedan ditt konto.
- [Kontrollera att larmen når telefonen](#kontrollera-att-larmen-når-telefonen): Hitta telefonen i instrumentpanelen och testa den.
- [Ring igenom tyst läge](#ring-igenom-tyst-läge): Kritiska larm och larmljudet.
- [Felsökning](#felsökning): Problem med inloggning, aviseringar och installation.
:::

## Innan du börjar

- En telefon eller surfplatta med Android 7.0 eller senare.
- Ett konto i ett OneUptime-projekt. För att bli larmad måste du också ha jour: se [Eskaleringsregler](/docs/on-call/escalation-rules).
- Adressen till ditt OneUptime: `https://oneuptime.com` på OneUptime Cloud, eller din egen, till exempel `https://oneuptime.example.com`. Appen ansluter bara över HTTPS.

## Installera appen

:::tabs
@tab Google Play
1. Öppna [OneUptime On-Call på Google Play](https://play.google.com/store/apps/details?id=com.oneuptime.oncall) på telefonen, eller sök efter OneUptime On-Call i Google Play.
2. Tryck på **Installera** och sedan på **Öppna**.

Google Play håller appen uppdaterad.
@tab APK
För en telefon utan Google Play. APK-filen byggs från samma kod för varje OneUptime-version och bifogas versionen på GitHub.

1. Öppna [den senaste APK-filen](https://github.com/OneUptime/oneuptime/releases/latest/download/oneuptime-on-call-android-app.apk) på telefonen.
2. Öppna den nedladdade filen. Om Android frågar, låt webbläsaren installera okända appar och tryck sedan på **Installera**.
3. Öppna OneUptime On-Call bland dina appar.

En APK uppdaterar sig inte själv: installera den senaste ovanpå då och då. Din inloggning och dina inställningar finns kvar.

En telefon utan Googles push-tjänst får sina larm via en push-app, till exempel [ntfy](https://docs.ntfy.sh/subscribe/phone/): installera en, öppna den en gång och öppna sedan OneUptime On-Call. Det kräver en version som är nyare än 1.8.0. Se [Larma telefoner utan Google](/docs/self-hosted/push-notifications#air-gapped-push-med-unifiedpush).
:::

## Logga in

```mermaid title="Vad appen gör när du loggar in"
flowchart TB
    Cloud["Appen öppnas på<br/>inloggningsskärmen<br/>för OneUptime Cloud"]
    Server["Egen drift: du byter<br/>server, och appen<br/>kontrollerar att ditt<br/>OneUptime svarar"]
    SignIn["Du loggar in: lösenord,<br/>Google, Microsoft,<br/>passnyckel eller SSO"]
    Allow["Du tillåter aviseringar"]
    Register["Appen registrerar<br/>telefonen i vart och<br/>ett av dina projekt"]
    Rules["Varje projekt lägger<br/>till telefonen i ditt<br/>”Så når man mig”"]
    Cloud --> Server --> SignIn --> Allow --> Register --> Rules
```

:::steps
### Anslut till ditt OneUptime
Öppna appen. Den öppnas på **Welcome back**, inloggningsskärmen för OneUptime Cloud, `https://oneuptime.com`: på OneUptime Cloud finns det inget att ändra. För ett OneUptime i egen drift trycker du på **Using self-hosted? Change server** längst ned, anger adressen till ditt OneUptime på **Connect your workspace** och trycker på **Connect**. Appen går vidare så snart `https://<your-oneuptime>/api/status` svarar. Inloggningsskärmen visar sedan ditt OneUptime under **Connected server**.

### Logga in på ditt konto
Använd det sätt ditt konto loggar in på:

- Din e-postadress och ditt lösenord, sedan **Sign In**. **Forgot password?** mejlar dig en länk för att välja ett nytt.
- **Sign in with SSO**, om din organisation använder enkel inloggning. Välj din leverantör, eller ange din jobbmejladress och tryck på **Continue**. En säker webbläsare öppnas, och du är tillbaka i appen så snart du har loggat in.
- **Continue with Google** eller **Sign in with Microsoft**, när ditt OneUptime erbjuder dem, som OneUptime Cloud gör. En säker webbläsare öppnas, och du är tillbaka i appen så snart du har loggat in.
- **Sign in with a passkey**, när du har lagt till en i instrumentpanelen: se [Lägg till en passnyckel](/docs/introduction/your-account#lägg-till-en-passnyckel). Webbläsaren öppnas för att bekräfta den och skickar dig sedan tillbaka.

Med tvåfaktorsautentisering påslagen anger du den sexsiffriga koden från din autentiseringsapp, eller en av dina reservkoder. En säkerhetsnyckel kan inte användas i appen. Kräver din administratör tvåfaktorsautentisering och du inte har konfigurerat den ännu, konfigurerar appen först en autentiseringsapp tillsammans med dig.

### Tillåt aviseringar
När Android frågar om OneUptime On-Call får skicka aviseringar trycker du på **Tillåt**. Android 13 och senare frågar; äldre versioner tillåter dem så länge du inte stänger av dem.

Appen registrerar sedan telefonen i vart och ett av dina projekt. Varje projekt visar den bland dina push-enheter och lägger till den i ditt ”Så når man mig”, så att dina larm når den från och med nu.
:::

Appen visar ett projekt i taget: tryck på projektets namn högst upp på en skärm för att byta. Ett projekt som kräver enkel inloggning står som **SSO Required** under **Settings → Manage Projects** tills du trycker på **Authenticate with SSO** där.

Vid en ny installation öppnar appen sedan **Get Ready for On-Call** en gång: tre steg så att ett larm når telefonen, även på natten med Stör ej på. Tillåt aviseringar, tryck på **Turn On Critical Alerts**, sedan på **Send Test Page**, och bekräfta testlarmet från dess avisering. **Not Now** lägger undan skärmen, och **Settings → Get Ready for On-Call** öppnar den igen när som helst. Måste åtkomst till Stör ej tillåtas i Android-inställningarna slås kritiska larm på så fort du kommer tillbaka till appen.

## Kontrollera att larmen når telefonen

:::steps
### Hitta telefonen i instrumentpanelen
Öppna **Användarinställningar → Aviseringsmetoder** och fliken **Push-aviseringar** i instrumentpanelen. Telefonen står under **Enheter för push-aviseringar** med sitt modellnamn. Varje projekt har sin egen lista.

### Skicka ett test
Klicka på **Testavisering** på telefonens rad. En avisering kommer fram på telefonen; tryck på den för att öppna appen.
:::

Dina jourregler avgör vilka larm som går till telefonen, och hur snabbt: se **Användarinställningar → Så når man mig**. En ny telefon får samma standardregler som alla andra metoder du lägger till.

## Ring igenom tyst läge

Som standard följer ett jourlarm telefonens ljudinställningar: en ljudlös telefon förblir tyst, och Stör ej håller tillbaka larmet. Kritiska larm låter jourlarm ringa igenom båda. De är avstängda tills du slår på dem, telefon för telefon.

```mermaid title="Om ett jourlarm ringer igenom på Android"
flowchart TB
    Page["Ett jourlarm<br/>till den här telefonen"]
    Rule{"Regel satt till<br/>Kritiskt larm?"}
    Device{"Critical On-Call<br/>Alerts på?"}
    Quiet["Följer telefonens<br/>ljud och Stör ej"]
    Loud["Spelar ditt larm<br/>genom tyst läge<br/>och Stör ej"]
    Page --> Rule
    Rule -->|"nej: Normal"| Quiet
    Rule -->|"ja"| Device
    Device -->|"nej"| Quiet
    Device -->|"ja"| Loud
```

:::steps
### Slå på Critical On-Call Alerts
Öppna **Settings** i appen och slå på **Critical On-Call Alerts** under **Notifications**.

### Tillåt åtkomst till Stör ej
Android öppnar sin lista **Åtkomst till Stör ej**. Slå på åtkomsten för OneUptime On-Call och gå tillbaka till appen: den kontrollerar åtkomsten och säger under reglaget om larm kommer att ringa igenom.

### Välj ett larmljud
Tryck på **Alarm Sound** under reglaget. Förutom telefonens eget ljud erbjuder appen Klaxon, Siren, Digital alarm, Smoke alarm och Rising alarm, som börjar mjukt och blir starkare. Tryck på spela upp bredvid ett ljud för att höra det. Ett kritiskt larm spelas med telefonens larmvolym, så håll den uppskruvad.

### Låt det ringa tills du svarar
Ett larm spelar sitt ljud en gång. Slå på **Ring Until Answered** under larmljudet så fortsätter det att ringa tills du öppnar eller avfärdar det, i upp till 10 minuter.
:::

Bara jourlarm ringer igenom, och bara från steg i ”Så når man mig” som är satta till **Kritiskt larm**, standardvärdet. Ett steg satt till **Normal** följer telefonens inställningar oavsett vad reglaget säger, så att du kan väckas av en kritisk incident och larmas tyst för en mindre. Skicka en **Testavisering** med telefonen tystad på samma sätt som på natten, för att höra vad ett larm kommer att göra.

I versioner nyare än 1.8.0 ringer ett kritiskt larm som ett alarm, så du hör det också på en telefon som står på vibration eller tyst. Till och med 1.8.0 ringer det bara igenom Stör ej: uppdatera appen.

Även **Ring Until Answered** kräver en version nyare än 1.8.0. Larmet slutar också ringa när du öppnar eller använder appen eller drar ned aviseringspanelen, och när en annan apps avisering låter. Efter 10 minuter ligger larmet kvar i panelen utan att ringa.

> [!IMPORTANT]
> En Samsung-telefon spelar inga aviseringsljud alls på **Tyst** eller **Vibrera**, så då ringer inget larm. För en lugn natt låter du den stå på **Ljud** och slår på **Stör ej**, eller ett läge som Sömn, med alarm tillåtna i det. Appens **Settings** säger det medan telefonen står på Tyst eller Vibrera.

## Undvik att larm kommer fram för sent

OneUptime skickar jourlarm med hög prioritet, som Android levererar även till en telefon som har legat stilla i timmar. En telefon som begränsar appens batterianvändning kan ändå hålla tillbaka dem:

- Öppna **Inställningar → Appar → OneUptime On-Call → Batteri** och välj **Obegränsad**. Vissa telefoner kallar det **Appens batteriförbrukning**.
- Kontrollera att appens aviseringar är på, under **Inställningar → Appar → OneUptime On-Call → Aviseringar**.
- Håll OneUptime On-Call utanför alla listor för batterisparande eller sovande appar som din telefon har.

## Lås appen

Slå på **Biometric Unlock** under **Settings** i appen, så frågar appen efter ditt fingeravtryck, ditt ansikte eller telefonens skärmlås varje gång den startar. Reglaget visas när telefonen har upplåsning med fingeravtryck eller ansikte konfigurerad. **Appearance** på samma skärm väljer ljust eller mörkt utseende, eller följer telefonen.

## Uppdatera, logga ut eller avinstallera

- **Uppdatera.** Google Play uppdaterar appen. För APK-filen installerar du den senaste ovanpå. Appens version står längst ner på dess skärm **Settings**.
- **Logga ut.** **Settings → Sign Out** loggar ut dig och tar bort telefonen från dina push-enheter i alla projekt, tillsammans med dess steg i ”Så når man mig”. Loggar du in igen kommer den tillbaka med standardstegen.
- **Avinstallera.** Ta bort appen som vilken annan app som helst. Var du fortfarande inloggad ligger telefonen kvar i din lista tills en push till den misslyckas: OneUptime markerar den då som **Tar inte emot aviseringar**. Ta bort den posten med **Ta bort**: installerar du appen igen och loggar in läggs telefonen till som en ny post med standardreglerna.

## Felsökning

:::details ”Could not connect to the server”
Appen nådde inte `https://<your-oneuptime>/api/status`. Kontrollera adressen, inklusive `https://`. Ligger ditt OneUptime i ett privat nätverk ansluter du först telefonen till det, till exempel via ditt VPN. Öppna adressen i telefonens webbläsare: den visar `{"status":"ok"}` när telefonen når OneUptime.
:::

:::details Inga aviseringar kommer fram
- Kontrollera i Androids inställningar att aviseringar är på för appen, och att Stör ej är av eller kritiska larm på.
- Kontrollera att telefonen står under **Push-aviseringar** i **Användarinställningar → Aviseringsmetoder**, och skicka en **Testavisering** till den.
- Öppna appens **Settings** på en telefon utan Googles push-tjänst: där står det när en push-app, till exempel ntfy, saknas.
- Är telefonen markerad som **Tar inte emot aviseringar**, öppnar du appen medan du är inloggad. Den registrerar telefonen igen; se [När en telefon måste registreras igen](/docs/mobile-desktop-apps/faq-troubleshooting#när-en-telefon-måste-registreras-igen).
- Kontrollera dina jourregler under **Användarinställningar → Så når man mig**.
- På ett OneUptime i egen drift kontrollerar du att servern når sitt push-relä: se [Push-aviseringar](/docs/self-hosted/push-notifications#nätverksåtkomst).
:::

:::details Kritiska larm är tysta på en tystad telefon
- Uppdatera appen: till och med version 1.8.0 förblir ett kritiskt larm tyst på en telefon som står på vibration eller tyst.
- Öppna **Settings** i appen: raderna under **Critical On-Call Alerts** säger vad som håller larm tysta och öppnar rätt inställning. Ofta tilläts inte åtkomst till Stör ej: tillåt den under **Inställningar → Aviseringar → Åtkomst till Stör ej** och gå tillbaka till appen. Har du valt ett larmljud måste även det ljudets aviseringskanal få åsidosätta Stör ej.
- Tillåt alarm i Stör ej, och i varje läge som slår på det.
- Låt en Samsung-telefon stå på **Ljud**, inte på **Tyst** eller **Vibrera**.
:::

:::details ”Appen installerades inte” när du installerar APK-filen
OneUptime On-Call finns redan på telefonen från en annan källa, som Google Play, och Android installerar inte den ena ovanpå den andra. Avinstallera den, installera APK-filen och logga in igen.
:::

:::details Inget reglage för Biometric Unlock
Reglaget visas när upplåsning med fingeravtryck eller ansikte är konfigurerad i Androids inställningar.
:::

## Nästa steg

:::cards
- [Vanliga frågor och felsökning](/docs/mobile-desktop-apps/faq-troubleshooting): Vad du gör när en telefon slutar få larm.
- [iOS-installation](/docs/mobile-desktop-apps/ios-installation): Samma app på en iPhone eller iPad.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Bestäm vem som larmas, och när.
- [Push-aviseringar](/docs/self-hosted/push-notifications): Så skickar ett OneUptime i egen drift larm till telefoner.
:::
