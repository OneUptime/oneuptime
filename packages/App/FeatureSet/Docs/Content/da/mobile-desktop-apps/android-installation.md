# Android-installation

Installer **OneUptime On-Call** på en Android-telefon eller -tablet, forbind den med dit OneUptime, og log ind. Send dig selv en testnotifikation bagefter, og lad akutte vagtalarmer ringe igennem lydløs og Forstyr ikke.

:::cards
- [Installer appen](#installer-appen): Fra Google Play, eller APK'en på en telefon uden Google Play.
- [Log ind](#log-ind): OneUptime Cloud eller dit eget OneUptime, derefter din konto.
- [Tjek, at alarmer når telefonen](#tjek-at-alarmer-når-telefonen): Find telefonen i dashboardet, og test den.
- [Ring igennem lydløs](#ring-igennem-lydløs): Kritiske advarsler og alarmlyden.
- [Fejlfinding](#fejlfinding): Problemer med login, notifikationer og installation.
:::

## Før du begynder

- En telefon eller tablet med Android 7.0 eller nyere.
- En konto i et OneUptime-projekt. For at blive tilkaldt skal du også have vagt: se [Eskaleringsregler](/docs/on-call/escalation-rules).
- Dit OneUptimes adresse: `https://oneuptime.com` på OneUptime Cloud, eller din egen, for eksempel `https://oneuptime.example.com`. Appen forbinder kun over HTTPS.

## Installer appen

:::tabs
@tab Google Play
1. Åbn [OneUptime On-Call på Google Play](https://play.google.com/store/apps/details?id=com.oneuptime.oncall) på telefonen, eller søg efter OneUptime On-Call i Google Play.
2. Tryk på **Installer** og derefter på **Åbn**.

Google Play holder appen opdateret.
@tab APK
Til en telefon uden Google Play. APK'en bygges fra den samme kode til hver OneUptime-udgivelse og vedhæftes udgivelsen på GitHub.

1. Åbn [den nyeste APK](https://github.com/OneUptime/oneuptime/releases/latest/download/oneuptime-on-call-android-app.apk) på telefonen.
2. Åbn den hentede fil. Hvis Android spørger, så lad din browser installere ukendte apps, og tryk derefter på **Installer**.
3. Åbn OneUptime On-Call fra dine apps.

En APK opdaterer ikke sig selv: installer den nyeste oven på den en gang imellem. Dit login og dine indstillinger bevares.

En telefon uden Googles push-tjeneste får sine alarmer gennem en push-app, for eksempel [ntfy](https://docs.ntfy.sh/subscribe/phone/): Installer en, åbn den én gang, og åbn så OneUptime On-Call. Det kræver en version nyere end 1.8.0. Se [Nå telefoner uden Google](/docs/self-hosted/push-notifications#air-gapped-push-med-unifiedpush).
:::

## Log ind

```mermaid title="Hvad appen gør, når du logger ind"
flowchart TB
    Cloud["Appen åbner på<br/>OneUptime Clouds<br/>loginskærm"]
    Server["Selv-hostet: du<br/>skifter server, og<br/>appen tjekker, at dit<br/>OneUptime svarer"]
    SignIn["Du logger ind:<br/>adgangskode, Google,<br/>Microsoft, adgangsnøgle<br/>eller SSO"]
    Allow["Du tillader notifikationer"]
    Register["Appen registrerer<br/>telefonen i hvert<br/>af dine projekter"]
    Rules["Hvert projekt føjer<br/>telefonen til dit<br/>»Sådan når man mig«"]
    Cloud --> Server --> SignIn --> Allow --> Register --> Rules
```

:::steps
### Forbind med dit OneUptime
Åbn appen. Den åbner på **Welcome back**, loginskærmen for OneUptime Cloud, `https://oneuptime.com`: på OneUptime Cloud er der intet at ændre. På et selv-hostet OneUptime skal du trykke på **Using self-hosted? Change server** nederst, indtaste adressen på dit OneUptime på **Connect your workspace** og trykke på **Connect**. Appen går videre, så snart `https://<your-oneuptime>/api/status` svarer. Loginskærmen viser derefter dit OneUptime under **Connected server**.

### Log ind på din konto
Brug den måde, din konto logger ind på:

- Din e-mail og adgangskode, derefter **Sign In**. **Forgot password?** e-mailer dig et link til at vælge en ny.
- **Sign in with SSO**, hvis din organisation bruger single sign-on. Vælg din udbyder, eller indtast din arbejds-e-mail og tryk på **Continue**. En sikker browser åbner, og du er tilbage i appen, så snart du er logget ind.
- **Continue with Google** eller **Sign in with Microsoft**, når dit OneUptime tilbyder dem, som OneUptime Cloud gør. En sikker browser åbner, og du er tilbage i appen, så snart du er logget ind.
- **Sign in with a passkey**, når du har tilføjet en i dashboardet: se [Tilføj en adgangsnøgle](/docs/introduction/your-account#tilføj-en-adgangsnøgle). Din browser åbner for at bekræfte den og sender dig derefter tilbage.

Med tofaktorgodkendelse slået til indtaster du den sekscifrede kode fra din godkendelsesapp, eller en af dine backupkoder. En sikkerhedsnøgle kan ikke bruges i appen. Kræver din administrator tofaktorgodkendelse, og har du ikke sat den op endnu, sætter appen først en godkendelsesapp op sammen med dig.

### Tillad notifikationer
Når Android spørger, om OneUptime On-Call må sende notifikationer, trykker du på **Tillad**. Android 13 og nyere spørger; ældre versioner tillader dem, så længe du ikke slår dem fra.

Appen registrerer derefter telefonen i hvert af dine projekter. Hvert projekt viser den blandt dine push-enheder og føjer den til dit »Sådan når man mig«, så dine alarmer når den fra nu af.
:::

Appen viser ét projekt ad gangen: tryk på projektets navn øverst på en skærm for at skifte. Et projekt, der kræver single sign-on, står som **SSO Required** under **Settings → Manage Projects**, indtil du trykker på **Authenticate with SSO** dér.

Ved en ny installation åbner appen derefter **Get Ready for On-Call** én gang: tre trin, så en advarsel når telefonen, også om natten med Forstyr ikke slået til. Tillad notifikationer, tryk på **Turn On Critical Alerts**, derefter på **Send Test Page**, og bekræft testalarmen fra dens notifikation. **Not Now** lægger skærmen væk, og **Settings → Get Ready for On-Call** åbner den igen når som helst. Skal adgang til Forstyr ikke tillades i Androids indstillinger, slås kritiske advarsler til, så snart du vender tilbage til appen.

## Tjek, at alarmer når telefonen

:::steps
### Find telefonen i dashboardet
Åbn **Brugerindstillinger → Notifikationsmetoder** og fanen **Push-notifikationer** i dashboardet. Telefonen står under **Enheder til push-notifikationer** med sit modelnavn. Hvert projekt har sin egen liste.

### Send en test
Klik på **Testnotifikation** i telefonens række. En notifikation kommer frem på telefonen; tryk på den for at åbne appen.
:::

Dine vagtregler bestemmer, hvilke alarmer der går til telefonen, og hvor hurtigt: se **Brugerindstillinger → Sådan når man mig**. En ny telefon får de samme standardregler som enhver anden metode, du tilføjer.

## Ring igennem lydløs

Som standard følger en vagtalarm telefonens lydindstillinger: en telefon på lydløs forbliver stille, og Forstyr ikke holder advarslen tilbage. Kritiske advarsler lader vagtalarmer ringe igennem begge. De er slået fra, indtil du slår dem til, telefon for telefon.

```mermaid title="Om en vagtalarm ringer igennem på Android"
flowchart TB
    Page["En vagtalarm<br/>til denne telefon"]
    Rule{"Regel sat til<br/>Kritisk advarsel?"}
    Device{"Critical On-Call<br/>Alerts slået til?"}
    Quiet["Følger telefonens<br/>lyd og Forstyr ikke"]
    Loud["Spiller din alarm<br/>igennem lydløs og<br/>Forstyr ikke"]
    Page --> Rule
    Rule -->|"nej: Normal"| Quiet
    Rule -->|"ja"| Device
    Device -->|"nej"| Quiet
    Device -->|"ja"| Loud
```

:::steps
### Slå Critical On-Call Alerts til
Åbn **Settings** i appen, og slå **Critical On-Call Alerts** til under **Notifications**.

### Tillad adgang til Forstyr ikke
Android åbner sin liste **Adgang til Forstyr ikke**. Slå adgangen til for OneUptime On-Call, og gå tilbage til appen: den tjekker adgangen og siger under kontakten, om alarmer vil ringe igennem.

### Vælg en alarmlyd
Tryk på **Alarm Sound** under kontakten. Ud over telefonens egen lyd tilbyder appen Klaxon, Siren, Digital alarm, Smoke alarm og Rising alarm, som starter blødt og bliver højere. Tryk på afspil ud for en lyd for at høre den. En kritisk alarm spiller med telefonens alarmlydstyrke, så hold den skruet op.

### Lad den ringe, til du svarer
En advarsel spiller sin lyd én gang. Slå **Ring Until Answered** til under alarmlyden, så bliver den ved med at ringe, til du åbner eller afviser den, i op til 10 minutter.
:::

Kun vagtalarmer ringer igennem, og kun fra trin i »Sådan når man mig«, der er sat til **Kritisk advarsel**, standarden. Et trin sat til **Normal** følger telefonens indstillinger, uanset hvad kontakten siger, så du kan blive vækket af en kritisk hændelse og tilkaldt stille for en mindre. Send en **Testnotifikation** med telefonen gjort lydløs på samme måde som om natten for at høre, hvad en advarsel vil gøre.

I versioner nyere end 1.8.0 ringer en kritisk advarsel som en alarm, så du også hører den på en telefon sat til vibration eller lydløs. Til og med 1.8.0 ringer den kun igennem Forstyr ikke: opdater appen.

**Ring Until Answered** kræver også en version nyere end 1.8.0. Advarslen holder også op med at ringe, når du åbner eller bruger appen eller trækker notifikationspanelet ned, og når en anden apps notifikation giver lyd. Efter 10 minutter bliver den liggende i panelet uden at ringe.

> [!IMPORTANT]
> En Samsung-telefon afspiller slet ingen notifikationslyde på **Lydløs** eller **Vibration**, så dér ringer ingen advarsel. Vil du have en stille nat, så lad den stå på **Lyd**, og slå **Forstyr ikke** eller en tilstand som Søvn til, med alarmer tilladt i den. Appens **Settings** siger det, mens telefonen står på Lydløs eller Vibration.

## Undgå, at alarmer kommer for sent

OneUptime sender vagtalarmer med høj prioritet, som Android leverer selv til en telefon, der har ligget stille i timevis. En telefon, der begrænser appens batteriforbrug, kan stadig holde dem tilbage:

- Åbn **Indstillinger → Apps → OneUptime On-Call → Batteri**, og vælg **Ubegrænset**. Nogle telefoner kalder det **Appens batteriforbrug**.
- Tjek, at appens notifikationer er slået til, under **Indstillinger → Apps → OneUptime On-Call → Notifikationer**.
- Hold OneUptime On-Call uden for enhver liste over batteribesparelse eller sovende apps, som din telefon har.

## Lås appen

Slå **Biometric Unlock** til under **Settings** i appen, så spørger appen om dit fingeraftryk, dit ansigt eller telefonens skærmlås, hver gang den starter. Kontakten vises, når telefonen har oplåsning med fingeraftryk eller ansigt sat op. **Appearance** på samme skærm vælger det lyse eller mørke udseende, eller følger telefonen.

## Opdater, log ud eller afinstaller

- **Opdater.** Google Play opdaterer appen. Til APK'en installerer du den nyeste oven på. Appens version står nederst på dens skærm **Settings**.
- **Log ud.** **Settings → Sign Out** logger dig ud og fjerner telefonen fra dine push-enheder i alle projekter, sammen med dens trin i »Sådan når man mig«. Logger du ind igen, kommer den tilbage med standardtrinnene.
- **Afinstaller.** Fjern appen som enhver anden. Var du stadig logget ind, bliver telefonen på din liste, indtil et push til den mislykkes: OneUptime markerer den så som **Modtager ikke notifikationer**. Slet den post med **Slet**: installerer du appen igen og logger ind, tilføjes telefonen som en ny post med standardreglerne.

## Fejlfinding

:::details »Could not connect to the server«
Appen kunne ikke nå `https://<your-oneuptime>/api/status`. Tjek adressen, inklusive `https://`. Er dit OneUptime på et privat netværk, så forbind telefonen til det først, for eksempel via dit VPN. Åbn den adresse i telefonens browser: den viser `{"status":"ok"}`, når telefonen kan nå OneUptime.
:::

:::details Der kommer ingen notifikationer
- Tjek i Androids indstillinger, at notifikationer er slået til for appen, og at Forstyr ikke er slået fra eller kritiske advarsler slået til.
- Tjek, at telefonen står under **Push-notifikationer** i **Brugerindstillinger → Notifikationsmetoder**, og send den en **Testnotifikation**.
- På en telefon uden Googles push-tjeneste skal du åbne appens **Settings**: De siger til, når der mangler en push-app, for eksempel ntfy.
- Er telefonen markeret som **Modtager ikke notifikationer**, så åbn appen, mens du er logget ind. Den registrerer telefonen igen; se [Når en telefon skal registreres igen](/docs/mobile-desktop-apps/faq-troubleshooting#når-en-telefon-skal-registreres-igen).
- Tjek dine vagtregler under **Brugerindstillinger → Sådan når man mig**.
- På et selv-hostet OneUptime skal du tjekke, at din server kan nå sit push-relæ: se [Push-notifikationer](/docs/self-hosted/push-notifications#netværksadgang).
:::

:::details Kritiske advarsler er tavse på en lydløs telefon
- Opdater appen: til og med version 1.8.0 forbliver en kritisk advarsel tavs på en telefon sat til vibration eller lydløs.
- Åbn **Settings** i appen: linjerne under **Critical On-Call Alerts** siger, hvad der holder advarsler tavse, og åbner den rigtige indstilling. Ofte blev adgang til Forstyr ikke ikke tilladt: tillad den under **Indstillinger → Notifikationer → Adgang til Forstyr ikke**, og gå tilbage til appen. Har du valgt en alarmlyd, skal den lyds notifikationskanal også have lov til at tilsidesætte Forstyr ikke.
- Tillad alarmer i Forstyr ikke og i alle tilstande, der slår det til.
- Lad en Samsung-telefon stå på **Lyd**, ikke på **Lydløs** eller **Vibration**.
:::

:::details »Appen blev ikke installeret«, når du installerer APK'en
OneUptime On-Call er allerede på telefonen fra en anden kilde, som Google Play, og Android installerer ikke den ene oven på den anden. Afinstaller den, installer APK'en, og log ind igen.
:::

:::details Ingen kontakt til Biometric Unlock
Kontakten vises, når oplåsning med fingeraftryk eller ansigt er sat op i Androids indstillinger.
:::

## Næste trin

:::cards
- [Ofte stillede spørgsmål og fejlfinding](/docs/mobile-desktop-apps/faq-troubleshooting): Hvad du gør, når en telefon holder op med at få alarmer.
- [iOS-installation](/docs/mobile-desktop-apps/ios-installation): Den samme app på en iPhone eller iPad.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Bestem, hvem der tilkaldes, og hvornår.
- [Push-notifikationer](/docs/self-hosted/push-notifications): Sådan sender et selv-hostet OneUptime alarmer til telefoner.
:::
