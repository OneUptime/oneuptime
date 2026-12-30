# iOS-installation

Installer **OneUptime On-Call** fra App Store på en iPhone eller iPad, forbind den med dit OneUptime, og log ind. Send dig selv en testnotifikation bagefter, og lad akutte vagtalarmer ringe igennem lydløs og Fokus.

:::cards
- [Installer appen](#installer-appen): Fra App Store.
- [Log ind](#log-ind): OneUptime Cloud eller dit eget OneUptime, derefter din konto.
- [Tjek, at alarmer når enheden](#tjek-at-alarmer-når-enheden): Find den i dashboardet, og test den.
- [Ring igennem lydløs](#ring-igennem-lydløs): Kritiske advarsler, alarmlyden og dens lydstyrke.
- [Fejlfinding](#fejlfinding): Problemer med login, notifikationer og kritiske advarsler.
:::

## Før du begynder

- En iPhone eller iPad med iOS 16.4 eller nyere, eller iPadOS 16.4 eller nyere.
- En konto i et OneUptime-projekt. For at blive tilkaldt skal du også have vagt: se [Eskaleringsregler](/docs/on-call/escalation-rules).
- Dit OneUptimes adresse: `https://oneuptime.com` på OneUptime Cloud, eller din egen, for eksempel `https://oneuptime.example.com`. Appen forbinder kun over HTTPS.

## Installer appen

1. Åbn [OneUptime On-Call i App Store](https://apps.apple.com/us/app/oneuptime-on-call/id6759615391) på din iPhone eller iPad, eller søg efter OneUptime On-Call i App Store.
2. Tryk på **Hent**, og bekræft med Face ID, Touch ID eller adgangskoden til din Apple-konto.
3. Tryk på **Åbn**, eller åbn OneUptime On-Call fra hjemmeskærmen.

App Store holder appen opdateret, så længe **Appopdateringer** er slået til under **Indstillinger → App Store**.

## Log ind

```mermaid title="Hvad appen gør, når du logger ind"
flowchart TB
    Cloud["Appen åbner på<br/>OneUptime Clouds<br/>loginskærm"]
    Server["Selv-hostet: du<br/>skifter server, og<br/>appen tjekker, at dit<br/>OneUptime svarer"]
    SignIn["Du logger ind:<br/>adgangskode, Google,<br/>Microsoft, adgangsnøgle<br/>eller SSO"]
    Allow["Du tillader notifikationer"]
    Register["Appen registrerer<br/>enheden i hvert<br/>af dine projekter"]
    Rules["Hvert projekt føjer<br/>enheden til dit<br/>»Sådan når man mig«"]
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
- **Sign in with a passkey**, når du har tilføjet en i dashboardet: se [Tilføj en adgangsnøgle](/docs/introduction/your-account#tilføj-en-adgangsnøgle). Et browserark åbner for at bekræfte den og sender dig derefter tilbage.

Med tofaktorgodkendelse slået til indtaster du den sekscifrede kode fra din godkendelsesapp, eller en af dine backupkoder. En sikkerhedsnøgle kan ikke bruges i appen. Kræver din administrator tofaktorgodkendelse, og har du ikke sat den op endnu, sætter appen først en godkendelsesapp op sammen med dig.

### Tillad notifikationer
Når iOS spørger, om OneUptime On-Call må sende dig notifikationer, trykker du på **Tillad**.

Appen registrerer derefter din iPhone eller iPad i hvert af dine projekter. Hvert projekt viser den blandt dine push-enheder og føjer den til dit »Sådan når man mig«, så dine alarmer når den fra nu af.
:::

Appen viser ét projekt ad gangen: tryk på projektets navn øverst på en skærm for at skifte. Et projekt, der kræver single sign-on, står som **SSO Required** under **Settings → Manage Projects**, indtil du trykker på **Authenticate with SSO** dér.

Ved en ny installation åbner appen derefter **Get Ready for On-Call** én gang: tre trin, så en advarsel når enheden, også om natten på lydløs. Tillad notifikationer, tryk på **Turn On Critical Alerts**, derefter på **Send Test Page**, og bekræft testalarmen fra dens notifikation. **Not Now** lægger skærmen væk, og **Settings → Get Ready for On-Call** åbner den igen når som helst. Skal kritiske advarsler tillades i iOS-indstillingerne, slås de til, så snart du vender tilbage til appen.

## Tjek, at alarmer når enheden

:::steps
### Find enheden i dashboardet
Åbn **Brugerindstillinger → Notifikationsmetoder** og fanen **Push-notifikationer** i dashboardet. Din iPhone eller iPad står under **Enheder til push-notifikationer** med sit modelnavn. Hvert projekt har sin egen liste.

### Send en test
Klik på **Testnotifikation** i enhedens række. En notifikation kommer frem på enheden; tryk på den for at åbne appen.
:::

Dine vagtregler bestemmer, hvilke alarmer der går til enheden, og hvor hurtigt: se **Brugerindstillinger → Sådan når man mig**. En ny enhed får de samme standardregler som enhver anden metode, du tilføjer.

## Ring igennem lydløs

Som standard følger en vagtalarm enhedens lydindstillinger: lydløs holder den stille, og et Fokus som Forstyr ikke holder den tilbage. Kritiske advarsler lader vagtalarmer ringe igennem begge. De er slået fra, indtil du slår dem til, enhed for enhed.

```mermaid title="Om en vagtalarm ringer igennem på en iPhone eller iPad"
flowchart TB
    Page["En vagtalarm<br/>til denne enhed"]
    Rule{"Regel sat til<br/>Kritisk advarsel?"}
    Device{"Critical On-Call<br/>Alerts slået til?"}
    Quiet["Følger enhedens<br/>lyd og Fokus"]
    Loud["Spiller din alarm,<br/>med din lydstyrke,<br/>igennem lydløs<br/>og Fokus"]
    Page --> Rule
    Rule -->|"nej: Normal"| Quiet
    Rule -->|"ja"| Device
    Device -->|"nej"| Quiet
    Device -->|"ja"| Loud
```

:::steps
### Slå Critical On-Call Alerts til
Åbn **Settings** i appen, og slå **Critical On-Call Alerts** til under **Notifications**.

### Tillad kritiske advarsler
Når iOS spørger, om OneUptime On-Call må sende kritiske advarsler, trykker du på **Tillad**. iOS tilføjer så en kontakt **Kritiske advarsler** for appen under **Indstillinger → Notifikationer → OneUptime On-Call**, hvor du kan ombestemme dig senere. Linjen under appens kontakt siger, om advarsler vil ringe igennem.

### Vælg en alarmlyd og dens lydstyrke
Tryk på **Alarm Sound** under kontakten. Ud over enhedens egen lyd til kritiske advarsler tilbyder appen Klaxon, Siren, Digital alarm, Smoke alarm og Rising alarm, som starter blødt og bliver højere. Tryk på afspil ud for en lyd for at høre den. Vælg derefter den lydstyrke, en alarm spiller med: 25 %, 50 %, 75 % eller 100 %, standarden.
:::

Kun vagtalarmer ringer igennem, og kun fra trin i »Sådan når man mig«, der er sat til **Kritisk advarsel**, standarden. Et trin sat til **Normal** følger enhedens indstillinger, uanset hvad kontakten siger, så du kan blive vækket af en kritisk hændelse og tilkaldt stille for en mindre. Send en **Testnotifikation** med enheden på lydløs for at høre, hvad en alarm vil gøre. Eksemplet på skærmen **Alarm Sound** spiller med ringelydstyrken og slet ikke på lydløs; en rigtig alarm ringer igennem lydløs med den lydstyrke, du valgte.

> [!NOTE]
> Kritiske advarsler kræver OneUptime On-Call 1.5.0 eller nyere fra App Store. Tidligere versioner blev bygget uden Apples tilladelse til kritiske advarsler, så iOS tilbød dem aldrig kontakten.

## Undgå, at alarmer bliver holdt tilbage

Uden kritiske advarsler kan et Fokus eller en opsummering holde advarsler tilbage:

- **Fokus.** Føj OneUptime On-Call til de apps, hvert Fokus tillader, under **Indstillinger → Fokus**.
- **Planlagt opsummering.** Hold OneUptime On-Call uden for den, under **Indstillinger → Notifikationer → Planlagt opsummering**: en notifikation i opsummeringen venter til opsummeringens næste tidspunkt.
- **Notifikationer.** Lad **Tillad notifikationer** være slået til under **Indstillinger → Notifikationer → OneUptime On-Call**.

## Lås appen

Slå **Biometric Unlock** til under **Settings** i appen, så spørger appen om Face ID, Touch ID eller din kode, hver gang den starter. Kontakten vises, når Face ID eller Touch ID er sat op på enheden. **Appearance** på samme skærm vælger det lyse eller mørke udseende, eller følger enheden.

## Opdater, log ud eller slet appen

- **Opdater.** App Store opdaterer appen; du kan også opdatere den fra din konto i App Store. Appens version står nederst på dens skærm **Settings**.
- **Log ud.** **Settings → Sign Out** logger dig ud og fjerner enheden fra dine push-enheder i alle projekter, sammen med dens trin i »Sådan når man mig«. Logger du ind igen, kommer den tilbage med standardtrinnene.
- **Slet.** Hold fingeren på appens symbol, og tryk på **Fjern app** og derefter **Slet app**. Var du stadig logget ind, bliver enheden på din liste, indtil et push til den mislykkes: OneUptime markerer den så som **Modtager ikke notifikationer**. Installerer du appen igen og logger ind, kommer den post som regel tilbage med sine regler; bruger du ikke enheden mere, så slet posten med **Slet**.

## Fejlfinding

:::details »Could not connect to the server«
Appen kunne ikke nå `https://<your-oneuptime>/api/status`. Tjek adressen, inklusive `https://`. Er dit OneUptime på et privat netværk, så forbind enheden til det først, for eksempel via dit VPN. Åbn den adresse i Safari på enheden: den viser `{"status":"ok"}`, når enheden kan nå OneUptime.
:::

:::details Der kommer ingen notifikationer
- Tjek, at **Tillad notifikationer** er slået til under **Indstillinger → Notifikationer → OneUptime On-Call**, og at intet Fokus holder alarmer tilbage.
- Tjek, at enheden står under **Push-notifikationer** i **Brugerindstillinger → Notifikationsmetoder**, og send den en **Testnotifikation**.
- Er enheden markeret som **Modtager ikke notifikationer**, så åbn appen, mens du er logget ind. Den registrerer enheden igen; se [Når en telefon skal registreres igen](/docs/mobile-desktop-apps/faq-troubleshooting#når-en-telefon-skal-registreres-igen).
- Tjek dine vagtregler under **Brugerindstillinger → Sådan når man mig**.
- På et selv-hostet OneUptime skal du tjekke, at din server kan nå sit push-relæ: se [Push-notifikationer](/docs/self-hosted/push-notifications#netværksadgang).
:::

:::details Ingen kontakt til kritiske advarsler i iOS' indstillinger
Slå først **Critical On-Call Alerts** til i appen: iOS tilføjer først sin kontakt, når appen har bedt om kritiske advarsler. Siger appen, at denne version ikke kan modtage kritiske advarsler, så opdater OneUptime On-Call fra App Store.
:::

:::details Kritiske advarsler er tavse
Åbn **Settings** i appen: linjen under **Critical On-Call Alerts** siger, hvad der mangler. Tjek, at **Kritiske advarsler** er slået til under **Indstillinger → Notifikationer → OneUptime On-Call**, og at lydstyrken på appens skærm **Alarm Sound** ikke står lavt.
:::

:::details Ingen kontakt til Biometric Unlock
Kontakten vises, når Face ID eller Touch ID er sat op under **Indstillinger → Face ID & kode** eller **Indstillinger → Touch ID & kode**.
:::

## Næste trin

:::cards
- [Ofte stillede spørgsmål og fejlfinding](/docs/mobile-desktop-apps/faq-troubleshooting): Hvad du gør, når en telefon holder op med at få alarmer.
- [Android-installation](/docs/mobile-desktop-apps/android-installation): Den samme app på Android.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Bestem, hvem der tilkaldes, og hvornår.
- [Push-notifikationer](/docs/self-hosted/push-notifications): Sådan sender et selv-hostet OneUptime alarmer til telefoner.
:::
