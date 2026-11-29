# Secrets de surveillance

Les secrets de moniteur gardent les mots de passe, clés d'API et jetons dont vos moniteurs ont besoin en dehors du moniteur lui-même. Vous enregistrez une valeur une fois, chiffrée, vous choisissez quels moniteurs peuvent l'utiliser, et vous y faites référence avec `{{monitorSecrets.NAME}}` là où le moniteur en a besoin.

:::cards
- [Ajouter un secret](#ajouter-un-secret): Enregistrer une valeur et choisir qui peut l'utiliser.
- [Choisir l'accès](#choisir-quels-moniteurs-peuvent-utiliser-un-secret): Tous les moniteurs, des moniteurs précis, ou les moniteurs qui ont certaines étiquettes.
- [Utiliser un secret](#utiliser-un-secret): Où `{{monitorSecrets.NAME}}` fonctionne.
- [Se connecter avec un code à usage unique](#se-connecter-avec-un-code-à-usage-unique): Permettre à un moniteur de franchir la connexion à deux facteurs d'un site.
:::

## Comment les secrets parviennent à un moniteur

Un secret est enregistré chiffré et n'est plus jamais affiché après son enregistrement. Avant de confier un moniteur à une sonde, OneUptime remplace chaque référence que le moniteur peut utiliser par la valeur déchiffrée ; une référence que le moniteur ne peut pas utiliser reste telle qu'elle est écrite. Un secret de code à usage unique fait exception : la sonde produit son code au moment où la vérification s'exécute (voir [Se connecter avec un code à usage unique](#se-connecter-avec-un-code-à-usage-unique)).

```mermaid title="Comment une référence de secret est remplie"
flowchart TB
    secret["Secret chiffré"] --> check{"Le moniteur peut-il l'utiliser ?"}
    check -->|Oui| value["Référence remplacée par la valeur"]
    check -->|Non| left["Référence laissée telle quelle"]
    value --> run["La vérification s'exécute avec la valeur"]
```

La sonde qui exécute la vérification reçoit la valeur, donc un moniteur qui utilise un secret doit s'exécuter sur des sondes de confiance : celles de OneUptime, ou une [sonde personnalisée](/docs/probe/custom-probe) que vous exploitez vous-même.

## Avant de commencer

- **Le forfait Growth ou supérieur**, sur OneUptime Cloud. Les installations auto-hébergées n'ont pas de forfaits.
- **Un rôle qui peut gérer les secrets** : Propriétaire du projet, Administrateur du projet, ou un rôle personnalisé avec l'autorisation Create Monitor Secret.

## Travailler avec les secrets

### Ajouter un secret

:::steps
1. Allez dans **Moniteurs → Paramètres → Secrets sortants des moniteurs** et cliquez sur **Créer : Secret de moniteur**.
2. Saisissez un **Nom** et la **Valeur du secret**. Le nom est ce à quoi vous faites référence, par exemple `ApiKey`. Il ne peut contenir que des lettres, des chiffres, des traits d'union (`-`) et des traits de soulignement (`_`), et deux secrets d'un même projet ne peuvent pas avoir le même. Pour la clé de configuration à deux facteurs d'un site, choisissez d'abord **Code à usage unique (TOTP)** (voir [Se connecter avec un code à usage unique](#se-connecter-avec-un-code-à-usage-unique)).
3. À l'étape **Accès**, choisissez quels moniteurs peuvent l'utiliser (voir la section suivante), puis cliquez sur **Créer : Secret de moniteur**.
:::

> [!IMPORTANT]
> Les secrets sont chiffrés et stockés de manière sécurisée. La valeur du secret n'est plus jamais affichée après son enregistrement — ni dans le tableau, ni dans le formulaire de modification, ni par l'API. Si vous perdez la valeur, vous devrez la récupérer là d'où elle vient et la définir de nouveau. Pour faire tourner un secret, utilisez le bouton **Mettre à jour la valeur secrète** sur sa ligne ; vous n'avez pas besoin de le supprimer et de le recréer. Le même bouton change aussi ce que contient le secret, **Texte** ou **Code à usage unique (TOTP)**, en même temps qu'une nouvelle valeur, et les moniteurs qui utilisent le secret adoptent le nouveau type à leur prochaine vérification.

### Choisir quels moniteurs peuvent utiliser un secret

Chaque secret a l'une de trois options d'accès :

| Option | Quels moniteurs peuvent utiliser le secret | À utiliser pour |
| --- | --- | --- |
| **Tous les moniteurs** | Chaque moniteur du projet, y compris ceux que vous créez plus tard. | Un identifiant que beaucoup de moniteurs partagent. |
| **Moniteurs spécifiques** | Seulement les moniteurs que vous choisissez. C'est la valeur par défaut, et les secrets créés avant ces options fonctionnent ainsi. | Un identifiant pour un ou quelques moniteurs. |
| **Moniteurs avec des étiquettes** | Les moniteurs qui ont au moins une des étiquettes que vous choisissez. Ajouter l'une de ces étiquettes à un moniteur lui donne l'accès, et retirer l'étiquette le lui retire à la prochaine exécution du moniteur. | Un identifiant pour un groupe de moniteurs qui évolue dans le temps. |

Vous pouvez changer l'option à tout moment avec **Modifier** sur la ligne du secret. Seule la liste de l'option choisie est conservée : passer à **Tous les moniteurs** vide les listes de moniteurs et d'étiquettes du secret, et passer de **Moniteurs spécifiques** à **Moniteurs avec des étiquettes**, ou l'inverse, vide la liste que vous quittez.

Un secret n'est jamais disponible pour les moniteurs d'un autre projet.

> [!WARNING]
> Quiconque peut modifier un moniteur qui peut utiliser un secret peut envoyer ce secret partout où le moniteur se connecte. Avec **Tous les moniteurs**, c'est quiconque peut créer ou modifier des moniteurs dans le projet. Avec **Moniteurs avec des étiquettes**, cela inclut aussi quiconque peut ajouter l'une de ces étiquettes à un moniteur.

Par l'API, l'option d'accès est le champ `monitorAccess` : `All Monitors`, `Specific Monitors` ou `Monitors With Labels`. Les champs `monitors` et `labels` contiennent les listes. Un secret créé sans `monitorAccess` reçoit `Specific Monitors`.

### Utiliser un secret

Pour utiliser un secret, écrivez `{{monitorSecrets.SECRET_NAME}}` dans un champ qui accepte les secrets. Par exemple, un en-tête de requête `Authorization: Bearer {{monitorSecrets.ApiKey}}` envoie la valeur du secret `ApiKey`.

Ces types de moniteurs et ces champs acceptent les secrets :

| Type de moniteur | Champs |
| --- | --- |
| API | L'URL, les en-têtes et le corps de la requête, et le certificat client, la clé privée et la phrase secrète (mTLS) |
| Site web | L'URL, et le certificat client, la clé privée et la phrase secrète (mTLS) |
| Ping, IP, Port, NTP, Certificat SSL | L'hôte ou l'URL à vérifier |
| DNS | Le nom de domaine et le serveur DNS |
| DNSSEC, Domaine | Le nom de domaine |
| Requête SQL | L'hôte, le nom de la base de données, le nom d'utilisateur, le mot de passe et la requête |
| Santé de la base de données | L'hôte, le nom de la base de données, le nom d'utilisateur et le mot de passe |
| Page de statut externe | L'URL de la page de statut |
| Moniteur synthétique, Code JavaScript personnalisé | Le script |
| Équipement réseau | La chaîne de communauté SNMP, et les clés d'authentification et de confidentialité SNMPv3 |

Les secrets sont remplis avant l'exécution du script d'un moniteur Moniteur synthétique ou Code JavaScript personnalisé, donc une référence comme `{{monitorSecrets.ApiKey}}` dans le script vaut la valeur déchiffrée au moment de l'exécution.

Si un moniteur fait référence à un secret qu'il ne peut pas utiliser, la référence reste telle quelle et n'est pas remplacée par la valeur.

Quand la vérification d'un moniteur API, Site web ou Page de statut externe échoue, son erreur ne nomme l'URL que par son schéma, son hôte et son port, comme `https://api.example.com`, si bien qu'un secret dans l'URL n'est jamais affiché.

Une vérification peut aussi renvoyer la valeur d'un secret : un navigateur cite l'URL d'une page qu'il n'a pas pu charger, un script journalise ce qu'il contient, et un serveur peut renvoyer la requête, les en-têtes ou le corps qu'il a reçus. OneUptime masque la valeur partout où elle apparaît dans ce que la vérification rapporte : l'erreur, les messages du journal et le résultat d'un script, le corps et les en-têtes d'une réponse, et la cause d'échec de la vérification et de chaque tentative. La valeur ne figure donc ni dans les journaux du moniteur, ni dans son résumé, ni dans le résultat d'un test de moniteur, ni dans la cause racine d'un incident ou d'une alerte. OneUptime écrit `[REDACTED]` à sa place et garde le reste : une page à `https://app.example.com/login?token={{monitorSecrets.Token}}` qui ne se charge pas est rapportée comme `https://app.example.com/login?token=[REDACTED]`. La valeur est trouvée quelle que soit la casse et quelle que soit la façon dont la vérification l'a écrite : encodée en pourcentage, échappée en JSON ou en HTML, ou en base64.

OneUptime ne masque pas :

- Une valeur de moins de 4 caractères, sans compter les espaces autour. Une valeur aussi courte fait partie du texte ordinaire, comme les nombres et les mots.
- Ce que montre une capture d'écran. Une capture d'écran est une image : un secret que la page affiche à l'écran y figure.

Les critères lisent une vérification telle qu'elle est rapportée. Écrivez un critère sur le texte autour d'un secret, comme `ERR_NAME_NOT_RESOLVED` ou `token=`, plutôt que sur la valeur du secret : un critère est visible par tous ceux qui peuvent lire le moniteur.

Quand vous testez un moniteur avant de l'enregistrer, seuls les secrets disponibles pour **Tous les moniteurs** sont remplis, car un nouveau moniteur ne figure sur aucune liste et n'a pas encore d'étiquettes. Une fois le moniteur enregistré, les tests utilisent chaque secret que le moniteur peut utiliser.

## Se connecter avec un code à usage unique

Certains sites demandent, à la connexion, un code issu d'une application d'authentification. Un secret **Code à usage unique (TOTP)** contient la clé de configuration de ce site, pour qu'un moniteur puisse se connecter comme vous : partout où le moniteur utilise le secret, la sonde produit le code actuel à partir de sa propre horloge, au moment où la vérification en a besoin. La clé de configuration est enregistrée chiffrée et n'est plus jamais affichée, comme toute valeur de secret, et elle n'est jamais écrite dans le moniteur.

1. Activez la connexion à deux facteurs pour le compte avec lequel le moniteur se connecte. Là où le site affiche un code QR, demandez plutôt à saisir la clé à la main, et copiez la clé de configuration ou le lien `otpauth://`.
2. Allez dans **Moniteurs → Paramètres → Secrets sortants des moniteurs**, cliquez sur **Créer : Secret de moniteur**, choisissez **Code à usage unique (TOTP)**, et collez la clé ou le lien dans **Clé de configuration**.
3. Vérifiez que le **Code actuel** affiché en dessous correspond au code qu'affiche maintenant votre application d'authentification, puis choisissez quels moniteurs peuvent utiliser le secret à l'étape **Accès**, comme pour tout secret.

| Ce que vous collez | Les codes que le moniteur produit |
| --- | --- |
| Une clé de configuration, comme `JBSW Y3DP EHPK 3PXP` | SHA1, 6 chiffres, et un nouveau code toutes les 30 secondes : ce que suppose toute application d'authentification |
| Un lien `otpauth://totp/` | Les paramètres `algorithm` (`SHA1`, `SHA256` ou `SHA512`), `digits` (`6` ou `8`) et `period` en secondes (`30` si le lien n'en indique pas) du lien |

| Type de moniteur | Où va le code, et quand il est produit |
| --- | --- |
| API | `{{monitorSecrets.NAME}}` dans l'URL, un en-tête de requête ou le corps de la requête, juste avant l'envoi de chaque tentative |
| Moniteur synthétique, Code JavaScript personnalisé | `{{monitorSecrets.NAME}}` dans le script, au démarrage du script, et `await oneuptime.getTotpCode("NAME")`, quand le script le demande |

Tout autre champ garde `{{monitorSecrets.NAME}}` tel qu'il est écrit. Dans le corps JSON d'une requête, mettez la référence entre guillemets, comme dans `{"otp": "{{monitorSecrets.LoginCode}}"}`, car un code peut commencer par un zéro.

Une connexion n'arrive en général à sa demande de code que quelques pages après le démarrage du script : demandez donc le code à cet endroit. Ce script se connecte avec un mot de passe et un code à usage unique :

```javascript
await page.goto("https://app.example.com/login");
await page.fill("#email", "monitoring@example.com");
await page.fill("#password", "{{monitorSecrets.AppPassword}}");
await page.click("button[type=submit]");

// The code is made now, when the sign-in asks for it.
await page.waitForSelector("#otp");
await page.fill("#otp", await oneuptime.getTotpCode("AppLoginCode"));
await page.click("button[type=submit]");

await page.waitForSelector(".dashboard", { timeout: 10000 });

return {
  data: { signedIn: true },
};
```

La sonde ne fournit jamais un code qui reste valable moins de cinq secondes, ou moins d'un tiers de la période quand la période est plus courte : elle attend plutôt le code suivant, cinq secondes au plus, et ne compte pas cette attente dans le temps d'exécution de la vérification. Chaque code qu'une vérification produit est affiché sous forme d'astérisques, comme `******`, dans ses messages du journal, son résultat, son erreur et les noms de ses captures d'écran. Une capture d'écran est une image de la page : prenez-la donc avant que le code soit saisi ou une fois que la page est passée à la suite.

> [!NOTE]
> C'est la sonde qui produit les codes : une sonde personnalisée doit donc exécuter OneUptime 17.1.0 ou une version ultérieure. Sur une sonde plus ancienne, une vérification qui a besoin d'un code ne s'exécute pas et échoue avec une phrase demandant de mettre la sonde à jour ; le formulaire du moniteur et la page de la sonde nomment une sonde trop ancienne, et [Mettre à jour une sonde](/docs/probe/custom-probe#mettre-à-jour-une-sonde) explique comment faire. L'horloge de la sonde doit aussi être juste, car une sonde décalée d'une minute produit des codes que le site a déjà dépassés.

## Dépannage

:::details `{{monitorSecrets.NAME}}` est envoyé littéralement
Le moniteur ne peut pas utiliser le secret, ou le nom ne correspond pas. Vérifiez l'option d'accès du secret avec **Modifier** sur sa ligne, et que le nom dans la référence est exactement le nom du secret.
:::

:::details Tester un nouveau moniteur ne remplit pas le secret
Avant qu'un moniteur soit enregistré, seuls les secrets disponibles pour **Tous les moniteurs** sont remplis. Enregistrez le moniteur, puis testez-le de nouveau.
:::

:::details Un champ ignore le secret
Seuls les champs du tableau ci-dessus acceptent les secrets. Dans tout autre champ, `{{monitorSecrets.NAME}}` est envoyé tel qu'il est écrit.
:::

:::details Une vérification affiche `[REDACTED]` là où se trouvait une valeur
La valeur d'un secret figurait dans ce que la vérification a rapporté, et OneUptime l'a masquée. Le texte autour, comme `token=[REDACTED]`, indique où le script ou la requête a utilisé le secret.
:::

:::details Le site refuse le code à usage unique
Vérifiez que le **Code actuel** correspondait à votre application d'authentification quand vous avez enregistré le secret, que l'horloge de la sonde est juste, et qu'une référence dans le corps JSON d'une requête est entre guillemets. Si la connexion met du temps à arriver à sa demande de code, demandez le code à cet endroit avec `oneuptime.getTotpCode`.
:::

:::details La vérification indique que la sonde est trop ancienne pour produire des codes à usage unique
La sonde exécute une version antérieure à OneUptime 17.1.0, qui ne peut pas produire de codes à usage unique, donc la vérification ne s'y est pas exécutée. Mettez la sonde à jour (voir [Mettre à jour une sonde](/docs/probe/custom-probe#mettre-à-jour-une-sonde)), ou faites vérifier le moniteur par des sondes qui exécutent 17.1.0 ou une version ultérieure.
:::

## Étapes suivantes

:::cards
- [Surveillance d'API](/docs/monitor/api-monitor): Envoyer un secret dans un en-tête de requête.
- [Surveillance synthétique](/docs/monitor/synthetic-monitor): Utiliser un secret dans un script de navigateur.
- [Surveillance de requêtes SQL](/docs/monitor/sql-monitor): Garder chiffré le mot de passe d'une base de données.
:::
