# SSO

L'authentification unique (SSO) permet aux personnes de votre projet de se connecter à OneUptime avec le fournisseur d'identité (IdP) de votre organisation, via SAML 2.0 ou OpenID Connect. Vous gérez les accès, les mots de passe et l'authentification multifacteur en un seul endroit, et vous pouvez exiger le SSO pour tout le monde dans le projet.

> [!NOTE]
> **Édition :** le SSO, y compris "Require SSO to sign in", fait partie de toutes les éditions d'OneUptime : les installations auto-hébergées l'obtiennent dans la Community Edition, sans licence. Sur OneUptime Cloud, il est disponible à partir du plan **Scale**. Consultez [Édition Enterprise](/docs/self-hosted/enterprise) pour voir ce que comprend chaque édition.

:::cards
- [Configurer un fournisseur SAML](#configurer-le-sso): Le créer dans OneUptime et donner deux URL à votre IdP.
- [Guides des fournisseurs d'identité](#guides-des-fournisseurs-didentité): Keycloak, Microsoft Entra ID et Okta, étape par étape.
- [OpenID Connect](#openid-connect-oidc): Se connecter plutôt via une application OIDC.
- [Exiger le SSO](#exiger-le-sso-pour-votre-projet): Faire du SSO le seul moyen d'entrer dans le projet.
:::

## Fonctionnement de la connexion SAML

Un fournisseur SAML relie un projet à une application de votre fournisseur d'identité. La personne qui se connecte choisit le projet sur la page **Connexion avec SSO** d'OneUptime, se connecte auprès de votre IdP et revient connectée.

```mermaid title="La connexion SAML, étape par étape"
sequenceDiagram
    actor U as Personne
    participant O as OneUptime
    participant I as Fournisseur d'identité
    U->>O: Connexion avec SSO,<br/>choix du projet
    O->>I: Requête SAML vers<br/>l'URL de connexion
    I->>U: Page de connexion
    U->>I: Identifiants et MFA
    I->>O: Assertion signée<br/>vers la Reply URL
    Note over O: Vérifie la signature<br/>et l'émetteur,<br/>lit l'e-mail dans le Name ID
    O->>U: Connectée au projet
```

OneUptime ne lit que quelques éléments de l'assertion envoyée par votre IdP :

| Dans l'assertion | Ce qu'OneUptime en fait |
| --- | --- |
| Signature | La vérifie avec le **Certificat public** du fournisseur. La réponse doit être signée et ne doit pas être chiffrée. |
| Issuer | Doit correspondre exactement à l'**Émetteur** du fournisseur. |
| Audience | Doit être l'**Identifiant (Entity ID)** du fournisseur. Une réponse que votre IdP a créée pour une autre application est refusée. |
| Recipient et Destination | Doivent être la **URL de réponse** du fournisseur, l'adresse à laquelle la réponse a été envoyée. |
| `NotBefore` et `NotOnOrAfter` | La réponse n'est acceptée que tant qu'ils le permettent, et au plus tard 10 minutes après son émission, avec 3 minutes de tolérance pour les horloges qui ne s'accordent pas. |
| Name ID | L'adresse e-mail de la personne. Ce doit être une adresse e-mail valide. |
| Attributs de nom | Le nom de la personne, utilisé quand OneUptime crée son compte : un nom d'affichage (`displayName`, ou `http://schemas.microsoft.com/identity/claims/displayname`), ou un prénom et un nom (`firstName` et `lastName`, ou les revendications `givenname` et `surname` que Microsoft Entra ID envoie par défaut). Facultatif. |
| `http://schemas.microsoft.com/identity/claims/objectidentifier` | L'ID d'objet de la personne, que Microsoft Entra ID envoie par défaut. La première connexion via le fournisseur y lie le compte, et une connexion ultérieure qui indique l'adresse e-mail du compte avec un autre ID d'objet est refusée. Facultatif. |

Chaque réponse ne connecte qu'une seule fois. Envoyée de nouveau, par exemple en revenant en arrière dans le navigateur après la connexion, elle est refusée : connectez-vous de nouveau.

Les personnes qui se connectent pour la première fois rejoignent les **Équipes** du fournisseur, qui décident de ce qu'elles peuvent faire : voir [Rôles et équipes des utilisateurs SSO](#rôles-et-équipes-des-utilisateurs-sso).

> [!NOTE]
> Sur OneUptime Cloud, la première fois qu'une personne se connecte au projet avec l'un de ses fournisseurs SAML ou OIDC, OneUptime lui envoie un lien par e-mail au lieu de la connecter. Elle l'ouvre, confirme que ce fournisseur peut la connecter, avec sa deuxième étape si elle utilise l'authentification à deux facteurs, puis poursuit la connexion. Le lien fonctionne une seule fois, pendant 24 heures. Cela se produit une fois par fournisseur, et de nouveau lorsque l'émetteur, les URL, le certificat, l'ID client ou la revendication de l'e-mail du fournisseur changent, lorsque la personne réinitialise son mot de passe par e-mail ou active l'authentification à deux facteurs, et si elle quitte le projet puis revient. Une personne que vous invitez et dont la connexion est gérée par le SSO ne reçoit pas cet e-mail, qu'elle ait déjà un compte OneUptime ou non, sauf si elle utilise l'authentification à deux facteurs : si elle choisit l'un des fournisseurs du projet sur la page qu'ouvre son invitation, elle est connectée immédiatement, car le lien de son invitation a déjà prouvé que la boîte de réception est la sienne. Les installations auto-hébergées connectent les personnes immédiatement. Sur OneUptime Cloud, toute connexion qui n'aboutit pas directement reçoit cette même réponse, que l'adresse ait un compte ou non : une personne sans compte reçoit aussi l'e-mail, et son compte est créé quand elle confirme, tandis qu'un compte bloqué ou un administrateur OneUptime ne reçoit aucun e-mail. Une installation auto-hébergée refuse plutôt ces deux cas avec un seul message. Seule exception sur OneUptime Cloud : une personne qui utilise l'authentification à deux facteurs et qui a confirmé un fournisseur avant que OneUptime ne demande la deuxième étape. Un code lui est demandé immédiatement, une seule fois, et elle ne reçoit aucun e-mail.

Sur une installation auto-hébergée qui ne peut pas envoyer d'e-mails, personne n'a confirmé l'adresse d'un compte créé avec un mot de passe : quelqu'un d'autre a donc pu le configurer. Une connexion avec le SSO du projet n'établit pas à qui appartient le compte, et ne supprime donc rien. C'est la première connexion avec le [SSO global](/docs/identity/global-sso) du serveur lui-même, Google ou Microsoft qui l'établit : OneUptime supprime alors le mot de passe, les clés d'accès, l'authentification à deux facteurs et les clients MCP connectés du compte, et le déconnecte partout ailleurs. Cela ne se produit pas tant que tout le serveur exige le SSO. Un compte créé par le SSO du projet est traité de la même façon sur toute installation auto-hébergée ; là, un lien de connexion ou de réinitialisation du mot de passe reçu par e-mail l'établit aussi.

Sur OneUptime Cloud, une personne qui rejoint le projet via le SSO occupe un siège, comme une personne que vous invitez. Si votre plan comprend un nombre fixe de sièges et qu'ils sont tous pris, les nouvelles personnes ne peuvent pas rejoindre le projet via le SSO tant qu'aucun siège ne s'est libéré.

## Configurer le SSO

Vous avez besoin de l'autorisation d'ajouter des fournisseurs SSO — **Propriétaire du projet**, **Administrateur du projet** ou **Create Project SSO** — et, sur OneUptime Cloud, du plan **Scale**. Pour le côté de votre fournisseur d'identité, consultez les [guides des fournisseurs d'identité](#guides-des-fournisseurs-didentité).

:::steps
1. **Ouvrir les paramètres du projet**

   - Ouvrez votre projet OneUptime
   - Allez dans **Paramètres du projet** > **Sécurité** > **SSO**

2. **Créer la configuration SSO**

   - Cliquez sur **Ajouter un fournisseur SAML**
   - Saisissez un **Nom** pour la configuration SSO (par exemple "Keycloak SAML" ou "Okta SAML")
   - Saisissez l'**URL de connexion** fournie par votre fournisseur d'identité
   - Saisissez l'**Émetteur** (Entity ID) fourni par votre fournisseur d'identité
   - Collez le **Certificat public** fourni par votre fournisseur d'identité
   - À l'étape **Connexion**, **Équipes** commence par l'équipe des membres de votre projet : les personnes qui se connectent pour la première fois rejoignent ces équipes. Seules les équipes dans lesquelles vous pourriez inviter quelqu'un sont acceptées : une équipe qui donne plus d'accès que vous n'en avez est signalée sous **Équipes**
   - Tout le reste est prérempli sous **Plus de champs** : la **Méthode de signature** (`RSA-SHA256`), la **Méthode de hachage** (`SHA256`) et une description ("Sign in with" suivi du nom). Ces deux méthodes ne sont qu'une note pour vous : chaque réponse indique comment elle est signée, et OneUptime la vérifie avec le certificat

3. **Récupérer les métadonnées SSO d'OneUptime**
   - L'enregistrement ouvre la boîte de dialogue **Configuration SSO**. Vous pouvez la rouvrir avec le bouton **Voir la configuration SSO**
   - Copiez l'**Identifiant (Entity ID)**, par exemple `https://oneuptime.com/<project-id>/<provider-id>` — il est nécessaire dans la configuration de votre IdP
   - Copiez la **URL de réponse (URL du service consommateur d'assertions)**, par exemple `https://oneuptime.com/identity/idp-login/<project-id>/<provider-id>` — elle est nécessaire dans la configuration de votre IdP
   - Un nouveau fournisseur est désactivé au départ. Une fois que votre IdP a ces deux valeurs, modifiez le fournisseur et activez **Activé**

4. **Tester le fournisseur**
   - Ouvrez le lien de la carte **Lien de connexion SSO** et choisissez le fournisseur sur la page qui s'ouvre. Vous êtes redirigé vers la page de connexion de votre fournisseur d'identité, puis revenez sur OneUptime, connecté
   - Une fois que cela fonctionne, vous pouvez [exiger le SSO](#exiger-le-sso-pour-votre-projet) pour le projet
:::

## Guides des fournisseurs d'identité

Choisissez votre fournisseur d'identité. Chaque guide récupère les valeurs de l'IdP, crée le fournisseur dans OneUptime, puis donne à l'IdP l'**Identifiant (Entity ID)** et la **URL de réponse** d'OneUptime.

:::tabs
@tab Keycloak
Keycloak est une solution open source répandue de gestion des identités et des accès. Il vous faut une instance Keycloak en fonctionnement avec un realm, et un accès administrateur à Keycloak et à OneUptime.

:::steps
1. **Rassembler les valeurs de votre realm**

   - **URL de connexion** : `https://<your-keycloak-domain>/auth/realms/<your-realm>/protocol/saml`
   - **Émetteur** : `https://<your-keycloak-domain>/auth/realms/<your-realm>`
   - **Certificat** : le certificat de signature du realm. Ouvrez `https://<your-keycloak-domain>/auth/realms/<your-realm>/protocol/saml/descriptor` et copiez la valeur `X509Certificate`, ou ouvrez **Realm settings** > **Keys** et cliquez sur **Certificate** pour la clé RS256

   Keycloak 17 et les versions suivantes servent ces URL sans le préfixe `/auth`. Placez le certificat entre ses propres lignes, comme ceci :

   ```text
   -----BEGIN CERTIFICATE-----
   MIICnzCCAYcCBgFyPZ8QFzANBgkqhkiG.......
   -----END CERTIFICATE-----
   ```

2. **Créer le fournisseur dans OneUptime**

   Allez dans **Paramètres du projet** > **Sécurité** > **SSO**, cliquez sur **Ajouter un fournisseur SAML** et renseignez :
   - **Nom** : un nom descriptif (par exemple `my-project-oneuptime`)
   - **URL de connexion** et **Émetteur** : les valeurs ci-dessus
   - **Certificat public** : le certificat, entre ses propres lignes `BEGIN CERTIFICATE` et `END CERTIFICATE`
   - **Méthode de signature** et **Méthode de hachage** : déjà définies sous **Plus de champs** (`RSA-SHA256` et `SHA256`)

   Enregistrez, puis copiez l'**Identifiant (Entity ID)** et la **URL de réponse (URL du service consommateur d'assertions)** depuis la boîte de dialogue qui s'ouvre.

3. **Créer le client Keycloak**

   Dans Keycloak, ouvrez **Clients** dans votre realm et créez un client, ou modifiez-en un existant :
   - **Client Protocol** (type de client) : `saml`
   - **Client ID** : l'**Identifiant (Entity ID)** d'OneUptime
   - **Root URL** et **Valid Redirect URIs** : votre URL OneUptime
   - **Assertion Consumer Service POST Binding URL** : la **URL de réponse (URL du service consommateur d'assertions)** d'OneUptime

4. **Ajuster les paramètres du client**

   - Réglez **Name ID Format** sur `email` et activez **Force Name ID Format**, pour que Keycloak envoie toujours l'e-mail comme Name ID
   - Dans l'onglet **Keys** du client, désactivez **Client signature required** (dans **Signing keys config**) : OneUptime ne signe pas ses requêtes de connexion

5. **Activer le fournisseur et le tester**

   Dans OneUptime, modifiez le fournisseur et activez **Activé**, puis ouvrez le lien de la carte **Lien de connexion SSO** et choisissez le fournisseur. Vous devez être redirigé vers la page de connexion Keycloak, puis revenir sur OneUptime.
:::
@tab Microsoft Entra ID
Microsoft Entra ID (anciennement Azure AD / Active Directory) est le service d'identité cloud de Microsoft. Il vous faut un tenant qui prend en charge les applications d'entreprise avec le SSO SAML, et un accès administrateur à Entra ID et à OneUptime. Sur OneUptime Cloud, si la galerie d'applications Microsoft Entra propose OneUptime, ajoutez l'application depuis la galerie : elle est livrée avec les revendications que lit OneUptime et les modèles de ses URL.

:::steps
1. **Créer une application d'entreprise dans Entra ID**

   - Connectez-vous au [Microsoft Entra admin center](https://entra.microsoft.com)
   - Allez dans **Identity** > **Applications** > **Enterprise applications** et cliquez sur **+ New application**
   - Depuis la galerie : recherchez OneUptime, sélectionnez l'application et cliquez sur **Create**
   - Sinon : cliquez sur **+ Create your own application**, saisissez un nom (par exemple "OneUptime"), sélectionnez **Integrate any other application you don't find in the gallery (Non-gallery)** et cliquez sur **Create**

2. **Copier les valeurs SAML d'Entra ID**

   - Dans l'application, allez dans **Single sign-on** et sélectionnez **SAML**
   - Dans **SAML Certificates**, téléchargez le **Certificate (Base64)**, ouvrez le fichier dans un éditeur de texte et copiez son contenu
   - Dans **Set up OneUptime**, copiez la **Login URL** et le **Microsoft Entra Identifier** (**Azure AD Identifier** dans les anciens tenants)

3. **Créer le fournisseur dans OneUptime**

   Allez dans **Paramètres du projet** > **Sécurité** > **SSO**, cliquez sur **Ajouter un fournisseur SAML** et renseignez :
   - **Nom** : un nom descriptif (par exemple `Azure AD SAML`)
   - **URL de connexion** : la **Login URL**
   - **Émetteur** : le **Microsoft Entra Identifier**
   - **Certificat public** : le certificat Base64, y compris les lignes `BEGIN CERTIFICATE` et `END CERTIFICATE`
   - **Méthode de signature** et **Méthode de hachage** : déjà définies sous **Plus de champs** (`RSA-SHA256` et `SHA256`)

   Enregistrez, puis copiez l'**Identifiant (Entity ID)** et la **URL de réponse (URL du service consommateur d'assertions)** depuis la boîte de dialogue qui s'ouvre.

4. **Donner à Entra ID les URL d'OneUptime**

   Dans **Basic SAML Configuration**, cliquez sur **Edit** et définissez :
   - **Identifier (Entity ID)** : l'**Identifiant (Entity ID)** d'OneUptime
   - **Reply URL (Assertion Consumer Service URL)** : la **URL de réponse** d'OneUptime

   Cliquez sur **Save**.

5. **Envoyer l'e-mail comme Name ID**

   Dans **Attributes & Claims**, cliquez sur **Edit**. L'application de la galerie a déjà ces réglages : vérifiez-les.
   - Réglez **Unique User Identifier (Name ID)** sur l'adresse e-mail de l'utilisateur : `user.mail`, ou `user.userprincipalname` lorsque c'est l'adresse e-mail
   - Réglez le **Name identifier format** sur `Email address`
   - Conservez les revendications par défaut d'Entra ID : les nouveaux comptes reçoivent le nom de la personne à partir de `givenname` et `surname`, et le compte est lié à l'ID d'objet de la personne, `objectidentifier`. Ajoutez éventuellement une revendication nommée `http://schemas.microsoft.com/identity/claims/displayname` avec l'attribut source `user.displayname`, pour donner plutôt aux nouveaux comptes le nom d'affichage. OneUptime ignore les autres revendications

6. **Attribuer des utilisateurs et des groupes**

   Dans **Users and groups** de l'application, cliquez sur **+ Add user/group**, sélectionnez les utilisateurs et les groupes qui doivent avoir accès au SSO, puis cliquez sur **Assign**.

7. **Activer le fournisseur et le tester**

   Dans OneUptime, modifiez le fournisseur et activez **Activé**, puis ouvrez le lien de la carte **Lien de connexion SSO** et choisissez le fournisseur. Vous devez être redirigé vers la page de connexion Microsoft, puis revenir sur OneUptime.
:::
@tab Okta
Okta est une plateforme d'identité largement utilisée qui prend en charge le SSO SAML. Il vous faut une organisation Okta avec un accès administrateur, et un accès administrateur à OneUptime. Sur OneUptime Cloud, si l'Okta Integration Network propose OneUptime, ajoutez l'application depuis ce catalogue : elle connecte les personnes depuis la page **Connexion avec SSO** d'OneUptime et depuis leur tableau de bord Okta, leur donne un compte lors de leur première connexion, et demande deux ID au lieu des URL d'OneUptime.

:::steps
1. **Ajouter OneUptime à Okta**

   - Dans l'Okta Admin Console, allez dans **Applications** > **Applications**
   - Depuis l'Okta Integration Network : cliquez sur **Browse App Catalog**, recherchez OneUptime et cliquez sur **Add Integration**. Okta demande l'**OneUptime Project ID** et l'**OneUptime SSO Provider ID** avant qu'OneUptime puisse les afficher : saisissez `0` dans les deux pour l'instant, vous les remplacerez à l'étape 4. Cliquez sur **Done**, puis passez à l'étape 2
   - Sinon, cliquez sur **Create App Integration**, sélectionnez **SAML 2.0** et cliquez sur **Next**, saisissez "OneUptime" comme **App name** et cliquez sur **Next**
   - Okta demande les URL d'OneUptime avant d'afficher les siennes. Pour l'instant, saisissez votre adresse OneUptime (par exemple `https://oneuptime.com`) comme **Single sign-on URL** et comme **Audience URI (SP Entity ID)** : vous remplacerez les deux à l'étape 4
   - Réglez **Name ID format** sur `EmailAddress` et **Application username** sur `Email`
   - Cliquez sur **Next**, sélectionnez **I'm an Okta customer adding an internal app** et cliquez sur **Finish**

2. **Copier les valeurs SAML d'Okta**

   Dans l'onglet **Sign On** de l'application, sous **SAML Signing Certificates**, repérez le certificat actif :
   - Cliquez sur **Actions** > **View IdP metadata**, puis copiez l'**URL de connexion** (Identity Provider Single Sign-On URL) et l'**Émetteur** (Identity Provider Issuer)
   - Cliquez sur **Actions** > **Download certificate**, ouvrez le fichier `.cert` dans un éditeur de texte et copiez son contenu

3. **Créer le fournisseur dans OneUptime**

   Allez dans **Paramètres du projet** > **Sécurité** > **SSO**, cliquez sur **Ajouter un fournisseur SAML** et renseignez :
   - **Nom** : un nom descriptif (par exemple `Okta SAML`)
   - **URL de connexion** et **Émetteur** : les valeurs d'Okta
   - **Certificat public** : le certificat, y compris les lignes `BEGIN CERTIFICATE` et `END CERTIFICATE`
   - **Méthode de signature** et **Méthode de hachage** : déjà définies sous **Plus de champs** (`RSA-SHA256` et `SHA256`)

   Enregistrez, puis copiez l'**Identifiant (Entity ID)** et la **URL de réponse (URL du service consommateur d'assertions)** depuis la boîte de dialogue qui s'ouvre.

4. **Donner à Okta les URL d'OneUptime**

   Pour l'application de l'Okta Integration Network, dans l'onglet **General**, cliquez sur **Edit** dans **App Settings**, et définissez :
   - **OneUptime Project ID** et **OneUptime SSO Provider ID** : les deux ID contenus dans l'**Identifiant (Entity ID)** d'OneUptime, `https://oneuptime.com/<project-id>/<provider-id>`

   Cliquez sur **Save**, puis vérifiez que **Application username format** vaut `Email` dans l'onglet **Sign On**.

   Pour votre propre application, dans l'onglet **General**, cliquez sur **Edit** dans **SAML Settings**, puis sur **Next**, et définissez :
   - **Single sign-on URL** : la **URL de réponse (URL du service consommateur d'assertions)** d'OneUptime
   - **Audience URI (SP Entity ID)** : l'**Identifiant (Entity ID)** d'OneUptime

   Ajoutez éventuellement les déclarations d'attribut `firstName`, avec la valeur `user.firstName`, et `lastName`, avec la valeur `user.lastName`, pour que les nouveaux comptes reçoivent le nom de la personne. Cliquez sur **Next**, puis sur **Finish**.

5. **Attribuer des personnes**

   Dans l'onglet **Assignments**, cliquez sur **Assign** > **Assign to People** ou **Assign to Groups**, sélectionnez qui obtient l'accès SSO, cliquez sur **Assign** pour chacun, puis sur **Done**.

6. **Activer le fournisseur et le tester**

   Dans OneUptime, modifiez le fournisseur et activez **Activé**, puis ouvrez le lien de la carte **Lien de connexion SSO** et choisissez le fournisseur. Vous devez être redirigé vers la page de connexion Okta, puis revenir sur OneUptime.
:::
@tab Autre
Le SSO d'OneUptime utilise SAML 2.0 et fonctionne avec tout fournisseur d'identité conforme :

:::steps
1. Récupérez l'**URL de connexion** (son point de terminaison SSO), l'**Émetteur** (son Entity ID) et le **Certificat public** (son certificat de signature X.509) de votre fournisseur d'identité. Si votre IdP ne les affiche qu'une fois une application créée, créez l'application avec votre adresse OneUptime comme URL provisoires.
2. Dans OneUptime, créez le fournisseur avec ces valeurs, puis copiez l'**Identifiant (Entity ID)** et la **URL de réponse (URL du service consommateur d'assertions)** depuis la boîte de dialogue **Configuration SSO** (ou **Voir la configuration SSO**).
3. Dans l'application SAML de votre fournisseur d'identité, définissez l'**Assertion Consumer Service URL / Reply URL** et l'**Entity ID / Audience URI** sur les valeurs d'OneUptime, et le **Name ID Format** sur l'adresse e-mail.
4. La **Méthode de signature** (`RSA-SHA256`) et la **Méthode de hachage** (`SHA256`) sont déjà définies sous **Plus de champs** ; elles ne sont qu'une note pour vous, car chaque réponse indique comment elle est signée
5. Activez **Activé** pour le fournisseur, puis testez-le avec le lien de la carte **Lien de connexion SSO**.
:::
:::

## OpenID Connect (OIDC)

Un projet peut aussi se connecter via un fournisseur OpenID Connect, comme Google Workspace, Okta, Microsoft Entra ID, Auth0 ou Keycloak. Vous avez besoin de l'autorisation d'ajouter des fournisseurs OIDC (**Propriétaire du projet**, **Administrateur du projet** ou **Create Project OIDC**) et, sur OneUptime Cloud, du plan **Scale**.

:::steps
1. Enregistrez auprès de votre fournisseur d'identité une application (un client OIDC) autorisée à utiliser le flux authorization code avec PKCE, et copiez son **URL de l'émetteur**, son **ID client** et son **Secret client**.
2. Dans OneUptime, allez dans **Paramètres du projet** > **Sécurité** > **SSO**. Sous les fournisseurs SAML, cliquez sur **Ajouter un fournisseur OIDC**.
3. Saisissez un **Nom** (ce que les personnes voient sur la page de connexion), l'**URL de l'émetteur**, l'**ID client** et le **Secret client**. Vous pouvez aussi coller l'URL de découverte du fournisseur dans **URL de l'émetteur**.
4. À l'étape **Connexion**, **Équipes** commence par l'équipe des membres de votre projet : les personnes qui se connectent pour la première fois rejoignent ces équipes. Tout le reste est prérempli sous **Plus de champs** : l'**URL de découverte** (l'émetteur suivi de `/.well-known/openid-configuration`), les **Portées** (`openid email profile`), les noms de revendications `email` et `name`, et une description ("Sign in with" suivi du nom). Ne les modifiez que si votre fournisseur l'exige. Seules les équipes dans lesquelles vous pourriez inviter quelqu'un sont acceptées : une équipe qui donne plus d'accès que vous n'en avez est signalée sous **Équipes**.
5. Enregistrez. La boîte de dialogue **Configuration OIDC** s'ouvre avec la **Redirect URI** : ajoutez-la aux URI de redirection autorisées de votre application. Un nouveau fournisseur est désactivé au départ : modifiez-le ensuite et activez **Activé**.
6. Ouvrez le lien de la carte **Lien de connexion SSO** et choisissez le fournisseur, pour vous connecter avec lui avant d'exiger le SSO pour le projet.
:::

## Adresses e-mail que votre fournisseur d'identité n'a pas vérifiées

Une connexion OpenID Connect trouve le compte OneUptime de la personne grâce à l'adresse e-mail que votre fournisseur d'identité envoie, et peut créer un compte avec cette adresse. Certains fournisseurs laissent les personnes mettre une adresse sur leur propre compte sans prouver qu'elle leur appartient, et l'indiquent dans la revendication standard `email_verified`. OneUptime ne connecte donc personne avec une adresse que votre fournisseur dit ne pas avoir vérifiée : quelqu'un aurait pu mettre l'adresse d'une autre personne sur son compte pour se connecter à sa place.

| `email_verified` | La connexion |
| --- | --- |
| `true`, ou `"true"` et `1` | Se poursuit |
| Non envoyé, comme avec Microsoft Entra ID et AD FS | Se poursuit |
| `false`, ou `"false"` et `0` | Est refusée |
| Toute autre valeur, comme `"yes"` | Est refusée : OneUptime ne peut pas trancher |

- La règle vaut pour chaque compte, sur le web et dans l'application mobile : un compte existant, y compris celui d'un administrateur, et celui que la connexion créerait. Une connexion refusée ne crée aucun compte, n'ajoute personne à une équipe, n'accepte aucune invitation et n'envoie aucun e-mail.
- OneUptime lit `email_verified` là d'où vient l'adresse, le jeton d'ID ou le point de terminaison userinfo, et seulement lorsque l'adresse est la revendication `email`. Un fournisseur configuré pour envoyer l'adresse dans une autre revendication, comme `preferred_username` ou `upn`, connecte les personnes comme avant : utilisez donc une revendication que vos utilisateurs ne peuvent pas modifier eux-mêmes.
- La personne voit "Your identity provider did not confirm your email address.", et on lui demande de vérifier son adresse auprès de votre fournisseur d'identité, ou de vous demander de la marquer comme vérifiée chez lui, puis de se reconnecter. L'application mobile affiche `provider_email_not_verified` avec le même conseil. Lorsqu'un compte a cette adresse, les journaux d'audit de ses projets enregistrent la tentative comme une connexion échouée.
- Les fournisseurs SAML ne lisent pas `email_verified`, pas plus que les fournisseurs OpenID Connect des pages de statut, des tableaux de bord et des formulaires, qui connectent les personnes comme leurs propres utilisateurs privés.

Les fournisseurs qui vérifient les adresses qu'ils envoient, comme Google et Okta, connectent les personnes comme avant. authentik et Keycloak peuvent demander une modification :

:::tabs
@tab authentik
authentik 2025.10 et versions ultérieures envoie `email_verified` à `false` pour tout le monde avec son mappage de portée `email` par défaut : personne ne se connecte donc par lui tant que vous n'avez pas remplacé ce mappage, comme le décrit le guide d'authentik [Verify email addresses](https://docs.goauthentik.io/add-secure-apps/providers/oauth2/verify-email-address/) :

1. Dans **Customization** > **Property Mappings**, cliquez sur **New Property Mapping**, sélectionnez **Scope Mapping** et cliquez sur **Next**.
2. Nommez le mappage, réglez **Scope name** sur `email`, saisissez l'**Expression** du guide qui correspond à la façon dont les adresses de vos utilisateurs sont vérifiées, et cliquez sur **Finish**.
3. Ouvrez le fournisseur de votre application, remplacez le mappage `email` par défaut par le vôtre dans **Scopes**, et enregistrez le fournisseur.

N'envoyez pas `true` pour chaque adresse tant que les personnes peuvent modifier leur propre adresse dans authentik : le mappage se porterait garant de n'importe quelle adresse que quelqu'un met sur son compte. Les versions antérieures à 2025.10 envoient `true` pour chaque adresse : n'y laissez donc pas les personnes modifier leur propre adresse.
@tab Keycloak
Keycloak envoie `email_verified` à `false` pour les personnes dont il n'a pas vérifié l'adresse : celles qu'un administrateur a créées avec **Email verified** désactivé, et celles qui se sont inscrites ou ont changé d'adresse pendant que **Verify email** était désactivé.

- Pour qu'elles la vérifient, activez **Verify email** dans **Realm settings** > **Login** > **Email settings**. Keycloak demande alors à chacune de vérifier son adresse par un e-mail lors de sa prochaine connexion : le realm a donc besoin d'un serveur de messagerie configuré.
- Pour vous porter vous-même garant de l'adresse d'une personne, activez **Email verified** sur sa page dans Keycloak et cliquez sur **Save**.
- Pour les personnes issues de LDAP ou d'Active Directory, activez **Trust Email** dans les **Advanced settings** du fournisseur, dans **User federation**. Keycloak marque alors une adresse comme vérifiée lorsqu'il importe la personne : activez **Email verified** pour les personnes qu'il a importées avant.
:::

## Se déconnecter aussi du fournisseur d'identité

Se déconnecter de OneUptime laisse la personne connectée chez le fournisseur d'identité : sur un ordinateur partagé, comme un écran de NOC ou une borne, la personne suivante qui choisit le fournisseur sur la page de connexion entre donc à la place de celle qui est partie. Sur un fournisseur SAML ou OIDC, activez **Se déconnecter aussi du fournisseur d'identité** sous **Plus de champs** pour qu'une déconnexion de OneUptime mette aussi fin à la session chez le fournisseur. C'est désactivé par défaut : sur un ordinateur portable personnel, cela déconnecterait aussi la personne de toutes les autres applications qui utilisent le fournisseur. Cela s'applique aux personnes qui se connectent dans un navigateur après l'activation ; l'application mobile se déconnecte de OneUptime seulement.

:::tabs
@tab SAML
Saisissez l'URL de déconnexion de votre fournisseur d'identité comme **URL de déconnexion** du fournisseur, sous **Plus de champs** : sans elle, l'option ne peut pas être activée. Donnez ensuite à votre fournisseur d'identité l'**URL de Single Logout** de la boîte de dialogue **Configuration SSO**, ainsi que le certificat avec lequel OneUptime signe ses demandes de déconnexion, via **Télécharger le certificat de signature** dans la même boîte de dialogue.

| Fournisseur d'identité | URL de déconnexion | Où vont l'URL de Single Logout et le certificat |
| --- | --- | --- |
| Okta | **Identity Provider Single Logout URL**, dans **View SAML setup instructions** sur l'onglet **Sign On** | Sur l'onglet **General**, modifiez les **SAML Settings**, cliquez sur **Show Advanced Settings** et cochez **Allow application to initiate Single Logout**. Mettez dans **Single Logout URL** l'URL de Single Logout et dans **SP Issuer** l'identifiant (Entity ID), puis téléversez le certificat comme **Signature Certificate**. |
| Microsoft Entra ID | **Logout URL**, dans **Set up OneUptime** | Dans **Basic SAML Configuration**, mettez l'URL de Single Logout dans **Logout Url (Optional)**. Entra ID n'a besoin d'aucun certificat. |
| Keycloak | Le point de terminaison SAML du realm, le même que l'URL de connexion | Sur l'onglet **Advanced** du client, mettez l'URL de Single Logout dans **Logout Service Redirect Binding URL**. Laissez **Front channel logout** activé. Keycloak n'a besoin d'aucun certificat tant que **Client signature required** est désactivé, comme configuré plus haut. |

Après une déconnexion là-bas, le fournisseur d'identité renvoie le navigateur vers l'URL de Single Logout, qui ouvre la page de connexion, ou indique que le fournisseur d'identité n'a pas confirmé la déconnexion. Quand la personne se déconnecte chez le fournisseur d'identité, ou d'une autre application qui l'utilise, un fournisseur d'identité qui envoie des demandes de déconnexion à ses applications, comme Keycloak et Microsoft Entra ID, la déconnecte aussi de OneUptime. OneUptime n'accepte qu'une demande signée par le fournisseur d'identité.
@tab OpenID Connect
Le navigateur passe par la déconnexion du fournisseur dès que OneUptime l'a déconnecté, et le fournisseur le renvoie vers la page de connexion de OneUptime. Enregistrez cette page auprès de votre fournisseur : la boîte de dialogue **Configuration OIDC** l'affiche comme URI de redirection après déconnexion, que les fournisseurs appellent post-logout redirect URI. Un fournisseur dont le document de découverte ne nomme aucun `end_session_endpoint`, comme Google, ne peut pas l'activer.

| Fournisseur d'identité | Où enregistrer l'URI de redirection après déconnexion |
| --- | --- |
| Okta | Sur l'onglet **General** de l'intégration, cliquez sur **Edit** dans **General Settings** et ajoutez-la à **Sign-out redirect URIs**. |
| Microsoft Entra ID | Dans l'inscription d'application, sous **Authentication**, ajoutez-la aux **Redirect URIs** de la plateforme **Web**. La **Front-channel logout URL** est un autre réglage, que OneUptime n'utilise pas. |
| Auth0 | Dans les **Settings** de l'application, ajoutez-la aux **Allowed Logout URLs**. Un tenant créé avant le 14 novembre 2023 doit aussi activer **RP-Initiated Logout End Session Endpoint Discovery** dans ses réglages **Advanced**, pour que son document de découverte nomme un `end_session_endpoint`. |
| Keycloak | Dans les réglages du client, ajoutez-la à **Valid post logout redirect URIs** (Keycloak 19 et versions ultérieures). |

Un fournisseur chez qui elle n'est pas enregistrée affiche sa propre page d'erreur après une déconnexion de OneUptime, au lieu de renvoyer la personne ; elle est tout de même déconnectée de OneUptime.
:::

## Se reconnecter pour confirmer que c'est bien vous

Avant que quelqu'un modifie sa façon de se connecter ou supprime son compte, OneUptime lui demande de [confirmer que c'est bien lui](/docs/introduction/your-account#confirmer-que-cest-bien-vous). Quelqu'un qui se connecte uniquement par votre fournisseur d'identité, sans mot de passe ni clé d'accès dans OneUptime, confirme avec **Se reconnecter** : OneUptime l'envoie chez le fournisseur et lui demande de le faire se reconnecter. Cela ne compte que lorsque le fournisseur indique qu'il s'est connecté à ce moment-là ou après, à une minute près pour les deux horloges. Un fournisseur qui le reconnecte aussitôt avec une session qu'il a déjà, ou qui n'indique pas quand il s'est connecté, ne confirme rien, et la personne est invitée à vous demander de le changer.

:::tabs
@tab SAML
OneUptime envoie `ForceAuthn="true"` et lit quand la personne s'est connectée dans le `AuthnInstant` de l'assertion.

| Fournisseur d'identité | Ce qu'il faut régler |
| --- | --- |
| Okta | Dans l'onglet **General**, modifiez **SAML Settings**, cliquez sur **Show Advanced Settings** et réglez **Honor Force Authentication** sur **Yes**. Réglé sur **No**, Okta ignore la demande. OneUptime vous le rappelle à côté d'un fournisseur Okta. |
| Microsoft Entra ID | Rien : Entra ID respecte la demande, et son `AuthnInstant` est le moment où la personne s'est connectée. |
| Keycloak | Rien : Keycloak respecte la demande, mais les versions 26.8.2 et antérieures peuvent l'ignorer quand la connexion est relancée sur la page de connexion de Keycloak, ce que corrigent 26.8.3 et 27.0.0. Son `AuthnInstant` est le moment où il répond, et non celui où la personne s'est connectée, donc OneUptime ne peut pas vérifier que Keycloak lui a redemandé, et le dit à côté du fournisseur. Connectez Keycloak par OpenID Connect pour une vérification que OneUptime fait lui-même. |
| Google Workspace | Rien à régler. Google n'indique pas s'il respecte la demande. Son `AuthnInstant` est la dernière connexion de la personne à Google : quelqu'un encore connecté à Google se déconnecte donc d'abord de Google. |
@tab OpenID Connect
OneUptime envoie `prompt=login` et `max_age=0`, ou seulement `prompt=login` à Microsoft Entra ID, et lit quand la personne s'est connectée dans le `auth_time` du jeton d'ID.

| Fournisseur d'identité | Ce qu'il faut régler |
| --- | --- |
| Okta | Rien : Okta respecte les deux et envoie toujours `auth_time`. |
| Microsoft Entra ID | Dans **Token configuration** de l'inscription d'application, cliquez sur **Add optional claim**, choisissez **ID** et ajoutez `auth_time` : Entra ID ne l'envoie que comme revendication facultative. Il respecte `prompt=login`. OneUptime ne lui envoie pas `max_age`, que Microsoft ne documente pas et qui, d'après des signalements, fait répondre Entra ID avec un jeton d'ID déjà expiré. |
| Keycloak | Gardez la portée client `basic` sur le client : elle porte `auth_time`. Keycloak 25 et les versions suivantes donnent cette portée à chaque client. |
| Google Workspace | Activez **Session age claims** pour le client OAuth, sous **Google Auth Platform** > **Settings** > **Advanced Settings** ; l'application doit être publiée et vérifiée. Google n'accepte aucune des deux demandes, donc OneUptime lui demande plutôt `auth_time`, et quelqu'un encore connecté à Google se déconnecte d'abord de Google. |
:::

## Rôles et équipes des utilisateurs SSO

OneUptime ne reprend pas les rôles ni les groupes de votre fournisseur d'identité. Ce qu'une personne peut faire dépend des équipes dont elle fait partie : un fournisseur ajoute les nouveaux venus à ses **Équipes**, et vous gérez les équipes et leurs autorisations dans OneUptime, comme le décrit [Utilisateurs, équipes et autorisations](/docs/permissions/index). Pour garder l'appartenance aux équipes alignée sur votre fournisseur d'identité, utilisez [SCIM](/docs/identity/scim). Chaque équipe que quelqu'un rejoint en se connectant est enregistrée sur la page **Journaux d'audit** de cette équipe, comme une modification faite par la personne qui s'est connectée.

Les équipes d'un fournisseur décident de ce que peuvent faire les personnes qui se connectent avec lui ; un fournisseur n'est donc enregistré qu'avec des équipes dans lesquelles la personne qui l'enregistre pourrait inviter quelqu'un. Chaque enregistrement les vérifie de nouveau : un fournisseur dont les équipes donnent plus d'accès que vous n'en avez ne peut être modifié que par quelqu'un dont l'accès les couvre, comme un Propriétaire du projet. Les fournisseurs enregistrés avant cette vérification continuent de connecter les personnes à leurs équipes. Toute personne autorisée à modifier un fournisseur peut toujours le désactiver, afin de pouvoir l'arrêter immédiatement.

## Domaines

**Connexion avec SSO** demande une adresse e-mail et propose les fournisseurs qui servent le domaine de cette adresse. Elle ne lit aucun compte : une adresse qui a un compte dans votre projet et une adresse sans aucun compte reçoivent la même réponse, la page ne dit donc rien de qui a un compte. Pour y être proposé, un fournisseur indique les domaines qu'il sert :

1. Ajoutez votre domaine dans **Paramètres du projet** > **Avancé** > **Domaines**, cliquez sur **Vérifier le domaine** sur sa ligne, puis ajoutez l'enregistrement TXT affiché au DNS du domaine. Dès que l'enregistrement est trouvé, le domaine est vérifié.
2. Modifiez le fournisseur et choisissez le domaine sous **Domaines** à l'étape **Connexion**. Seuls les domaines vérifiés du projet sont listés.

**Connexion avec SSO** propose alors le fournisseur à toute adresse de ce domaine, quelle que soit la personne qui la saisit. Le domaine doit correspondre exactement : `acme.com` ne couvre pas `eu.acme.com`, ajoutez donc chaque domaine avec lequel on se connecte.

Les fournisseurs configurés avant l'arrivée des domaines ont reçu les domaines vérifiés de leur projet lors de la mise à niveau de OneUptime : chaque domaine que le projet avait vérifié, sauf si un autre projet l'avait vérifié aussi. Choisissez vous-même un tel domaine s'il est à vous. Un domaine ajouté mais jamais vérifié n'a été donné à aucun fournisseur.

Un fournisseur qui n'indique aucun domaine vérifié n'y est proposé à personne. Sa colonne **Domaines** indique **Aucun domaine vérifié**, et un avis au-dessus de vos fournisseurs le nomme et dit quoi faire. Tant que le projet n'a aucun domaine vérifié, **Vérifier un domaine** dans l'avis ouvre **Domaines**.

Une personne dont l'e-mail est sur un autre domaine, comme un prestataire, n'y trouve pas de fournisseur non plus. Partagez-lui le lien de connexion SSO de votre projet : copiez-le depuis la carte **Lien de connexion SSO** sous vos fournisseurs. Il liste les fournisseurs du projet et ne demande aucune adresse e-mail, il ne dit donc rien de qui a un compte. Une connexion lancée depuis votre fournisseur d'identité fonctionne aussi, quel que soit le domaine.

## Exiger le SSO pour votre projet

Configurer un fournisseur n'empêche personne de se connecter avec un mot de passe. Pour faire du SSO le seul moyen d'entrer dans le projet, utilisez l'interrupteur **Exiger le SSO pour la connexion** dans **Paramètres du projet** > **Sécurité** > **SSO**, sous vos fournisseurs :

:::steps
1. Testez d'abord votre fournisseur avec le lien de la carte **Lien de connexion SSO**.
2. Activez **Exiger le SSO pour la connexion**. OneUptime demande confirmation avant d'enregistrer quoi que ce soit : à partir de ce moment, tout le monde dans le projet, vous compris, doit se connecter avec le SSO pour l'ouvrir, et toute personne connectée avec un mot de passe est exclue du projet jusqu'à ce qu'elle se connecte avec le SSO.
3. Cliquez sur **Exiger le SSO** pour confirmer. L'interrupteur enregistre immédiatement ; il n'y a pas de bouton d'enregistrement séparé.
:::

Pour activer **Exiger le SSO pour la connexion**, il faut un fournisseur qui connecte des personnes au projet : l'un de ses propres fournisseurs SAML ou OIDC activé, ou un fournisseur global activé qui connecte des personnes à ce projet. Sans fournisseur, OneUptime refuse et indique d'activer d'abord un fournisseur pour le projet et de le tester. Si vous choisissez un fournisseur que le projet exige, ce doit être l'un d'eux, et la même vérification a lieu lorsque vous exigez plus tard un autre fournisseur.

Un enregistrement qui envoie **Exiger le SSO pour la connexion** activé alors qu'il l'est déjà, ou qui nomme le fournisseur déjà exigé par le projet, est vérifié de la même façon — l'API, Terraform et d'autres outils envoient souvent tous les paramètres à chaque enregistrement. Ainsi, tant que le projet n'a aucun fournisseur qui connecte des personnes, ou si le fournisseur exigé a été désactivé depuis, un tel enregistrement est refusé avec les mêmes mots, quoi qu'il modifie par ailleurs : activez d'abord un fournisseur, exigez-en un autre ou désactivez **Exiger le SSO pour la connexion**.

Un nouveau projet est soumis à la même règle. Il n'a pas encore de fournisseur à lui ; le créer avec **Exiger le SSO pour la connexion** déjà activé — seul un administrateur principal (master admin) le peut — nécessite donc un fournisseur global activé qui connecte des personnes à tous les projets, et la création est refusée avec les mêmes mots sans lui. Créez le projet, configurez et testez son fournisseur, puis activez l'interrupteur.

Tant que tout le serveur exige le SSO (**Admin** > **Paramètres** > **Authentification unique** > **Exiger le SSO pour la connexion**), la création de tout projet nécessite aussi un tel fournisseur global, sinon personne, pas même la personne qui l'a créé, ne pourrait ouvrir le projet. Sans lui, la création d'un projet est refusée, et le message demande à un administrateur du serveur d'en activer un. Les administrateurs principaux peuvent toujours créer des projets.

Désactiver **Exiger le SSO pour la connexion** enregistre dès que vous basculez l'interrupteur et laisse immédiatement les membres revenir avec leur mot de passe — sauf si quelqu'un le réactive au même instant ; un serveur d'application peut alors mettre jusqu'à une minute à suivre. Les Propriétaires du projet et les Administrateurs du projet, ainsi que les membres disposant de l'autorisation **Edit Project**, peuvent le modifier ; les autres voient l'interrupteur verrouillé, avec l'autorisation qu'il leur faudrait.

> [!NOTE]
> Sur OneUptime Cloud, exiger le SSO nécessite le plan **Scale**, et le désactiver fonctionne avec tous les plans. En dessous de Scale, **Paramètres du projet** > **Sécurité** > **SSO** affiche l'offre de mise à niveau du plan ; un projet qu'un essai Scale a laissé en exigeant le SSO y trouve aussi **Exiger le SSO pour la connexion**, sous l'offre, afin de pouvoir le désactiver. Le réactiver nécessite **Scale**.

### Gérer la connexion de vos membres avec le SSO

Exiger le SSO garde les données de votre projet derrière votre fournisseur d'identité, mais vos membres peuvent toujours définir dans OneUptime un mot de passe, des clés d'accès et l'authentification à deux facteurs, ce que votre projet ne demande jamais. Tant que **Exiger le SSO pour la connexion** est activé, un second interrupteur en dessous, **Gérer la connexion avec le SSO**, y met fin. Sur OneUptime Cloud, l'authentification à deux facteurs est tout de même demandée une fois pour chaque fournisseur qui les connecte.

La connexion d'une personne est gérée par le SSO quand chaque projet auquel elle appartient, y compris tout projet auquel elle est invitée, exige le SSO et a activé **Gérer la connexion avec le SSO**. Elle ne peut alors définir ni mot de passe, ni clé d'accès, ni clé de sécurité, ni application d'authentification, ni codes de secours, ni authentification à deux facteurs, **Mot de passe oublié ?** ne lui envoie aucun lien, et son **Profil utilisateur** nomme son fournisseur d'identité au lieu de proposer ces réglages. Rien ne change à la connexion : un mot de passe qu'elle a déjà la connecte toujours à OneUptime, et votre projet demande le SSO comme avant.

La règle est vérifiée à chaque fois, donc :

- **Une personne dans un projet qui ne gère pas la connexion** : dès qu'elle est membre d'un projet, ou invitée dans un projet, qui n'exige pas le SSO ou n'a pas activé **Gérer la connexion avec le SSO**, elle retrouve ses réglages, et son **Profil utilisateur** nomme ce projet comme la raison. Si elle le quitte, sa connexion est de nouveau gérée. Un compte peut appartenir à de nombreuses organisations : une organisation ne décide donc jamais pour les projets d'une autre.
- **Des projets avec des fournisseurs différents** : une personne dans deux projets qui gèrent tous deux la connexion, chacun avec son propre fournisseur d'identité, est gérée, et son profil nomme les deux fournisseurs.
- **Les administrateurs principaux** gardent toujours leurs propres réglages, à une exception près : sur une installation auto-hébergée qui ne peut pas envoyer d'e-mails, une personne devenue administrateur principal après son inscription les perd lors de sa première connexion avec le SSO global, et devrait alors définir un nouveau mot de passe.
- **Ce que les personnes ont configuré avant** est conservé, inutilisé par votre projet, jusqu'à ce qu'il soit effacé : par les Propriétaires du projet (voir ci-dessous), ou par un administrateur du serveur sur la page **Authentification** de la personne dans l'Admin Dashboard, avec **Effacer les paramètres de connexion**. Sur une installation auto-hébergée qui ne peut pas envoyer d'e-mails, la première connexion de la personne avec le SSO global, Google ou Microsoft le supprime aussi. Sur OneUptime Cloud, la deuxième étape est tout de même demandée une fois pour chaque fournisseur qui les connecte : une personne qui n'a plus de code demande à un Propriétaire du projet d'effacer ses paramètres, ou écrit à support@oneuptime.com.

**Gérer la connexion avec le SSO** enregistre dès que vous basculez l'interrupteur, ne supprime rien, et le désactiver rend aussitôt leurs réglages à tous. Qui peut modifier **Exiger le SSO pour la connexion** peut le modifier, avec les mêmes plans. Quand **Exiger le SSO pour la connexion** est désactivé, il est masqué et ne change rien.

### Effacer ce que vos membres ont enregistré avant

Tant que **Gérer la connexion avec le SSO** est activé, les Propriétaires du projet voient en dessous combien de ses membres ont encore un mot de passe ou une authentification à deux facteurs enregistrés dans OneUptime. **Effacer les paramètres de connexion** supprime, après confirmation, leurs mots de passe avec tout lien de réinitialisation ou de connexion, leurs clés d'accès, clés de sécurité, applications d'authentification et codes de secours, désactive l'authentification à deux facteurs et met fin aux sessions qu'ils ont ouvertes sans SSO. C'est irréversible.

Un compte peut appartenir à de nombreuses organisations : vous ne pouvez donc effacer les réglages que des personnes dont votre organisation est responsable. Votre organisation, ce sont les projets dont vous êtes propriétaire : les réglages d'une personne ne sont effacés que si chaque projet auquel elle appartient, y compris tout projet auquel elle est invitée, est un projet dont vous êtes **Propriétaire du projet** et qui a activé **Gérer la connexion avec le SSO**. Toutes les autres personnes gardent leurs réglages :

- une personne membre d'un projet, ou invitée dans un projet, dont vous n'êtes pas propriétaire ou qui ne gère pas la connexion avec le SSO ;
- une personne seulement invitée dans votre projet, qui ne l'a pas encore rejoint ;
- les administrateurs principaux, et vous : changez vos propres réglages dans votre **Profil utilisateur**.

Pour effacer les paramètres d'une seule personne, ouvrez **Utilisateurs** : la ligne de chaque personne que vous pouvez effacer indique **Paramètres de connexion enregistrés**, et **Effacer les paramètres de connexion** dans son menu n'efface que les siens, selon la même règle, après une question qui liste ce qui sera supprimé.

Chaque personne dont les réglages sont effacés reçoit un e-mail indiquant ce qui a été supprimé et qu'elle se connecte désormais avec le SSO, et les journaux d'audit de vos projets enregistrent l'effacement à votre nom. Seul un **Propriétaire du projet** peut effacer, connecté au tableau de bord : jamais avec une clé d'API. Effacer vous demande d'abord de [confirmer que c'est bien vous](/docs/introduction/your-account#confirmer-que-cest-bien-vous).

## Désactiver ou supprimer un fournisseur

| Ce que vous modifiez | Les personnes qui se sont connectées avec le fournisseur |
| --- | --- |
| Le désactiver ou le supprimer | Se reconnectent avec le SSO à leur prochaine requête, là où le SSO est exigé |
| Un nouveau certificat ou secret client, d'autres URL, un nouveau nom ou d'autres équipes | Restent connectées |
| L'activer | Peuvent se connecter avec lui immédiatement |

Désactiver ou supprimer un fournisseur SAML ou OIDC met fin aux connexions qu'il a accordées. Dans un projet qui exige le SSO, lui-même ou parce que tout le serveur l'exige :

- Toute personne qui s'est connectée avec lui doit se reconnecter avec le SSO à sa prochaine requête, et les pages qu'elle a ouvertes cessent aussitôt de recevoir les mises à jour en direct.
- Un client MCP qu'une personne a connecté après s'être connectée avec lui cesse de fonctionner dans le projet. Reconnectez-le après vous être connecté avec le SSO.
- Réactiver le fournisseur ne rétablit pas ces connexions : les personnes se reconnectent avec lui.

Modifier tout autre élément d'un fournisseur laisse tout le monde connecté : un nouveau certificat ou secret client, d'autres URL, un nouveau nom ou d'autres équipes. Leurs connexions ont été vérifiées au moment où elles ont eu lieu, et la connexion suivante utilise les nouveaux paramètres.

Tant que le projet exige le SSO, OneUptime garde un moyen d'y entrer : vous ne pouvez ni désactiver ni supprimer le dernier fournisseur avec lequel les personnes peuvent se connecter au projet, en comptant les fournisseurs globaux qui y connectent des personnes, ni le fournisseur que le projet exige. Désactivez d'abord **Exiger le SSO pour la connexion**.

Activer un fournisseur permet de se connecter avec lui immédiatement.

Quand tout le serveur exige le SSO (**Admin** > **Paramètres** > **Authentification unique** > **Exiger le SSO pour la connexion**), chaque projet garde de la même façon un moyen d'y entrer, même un projet qui n'exige pas le SSO lui-même : activez d'abord un autre fournisseur pour lui.

Les fournisseurs globaux sont soumis à la même règle : une modification de l'un d'eux, ou de ses projets attachés, qui laisserait sans fournisseur un projet exigeant le SSO est refusée, en nommant le projet. Consultez [SSO global](/docs/identity/global-sso#désactiver-ou-supprimer-un-fournisseur).

Là où ni le projet ni le serveur n'exigent le SSO, désactiver un fournisseur bloque les nouvelles connexions avec lui. Les personnes déjà connectées le restent, comme celles qui se sont connectées avec un mot de passe.

## Fournisseurs conservés sous le plan Scale

Un fournisseur SAML ou OIDC qu'un projet possède encore continue de connecter des personnes après la fin d'un essai Scale ou une rétrogradation du plan. C'est pourquoi, en dessous de Scale, la page **SSO** liste les fournisseurs du projet sous l'offre de mise à niveau (**Fournisseurs SAML encore configurés**, **Fournisseurs OIDC encore configurés**) :

- **Désactiver** arrête un fournisseur immédiatement. OneUptime demande d'abord confirmation.
- **Supprimer** le retire.

Ajouter un fournisseur, en modifier un ou le réactiver nécessite **Scale**. Les personnes autorisées sont les mêmes qu'avec Scale : désactiver un fournisseur nécessite l'autorisation de le modifier, le supprimer l'autorisation de le supprimer.

Tant que le projet exige encore le SSO, sa page **SSO** affiche aussi **Exiger le SSO pour la connexion** : désactivez-le avant de désactiver le dernier fournisseur. D'ici là, le dernier fournisseur avec lequel les personnes peuvent se connecter ne peut être ni désactivé ni supprimé, pour que personne ne soit exclu du projet.

La page **Authentification unique** d'une page de statut liste ses propres fournisseurs de la même façon, dans ses onglets **SAML** et **OIDC**. Tant que la page de statut exige encore le SSO, les deux onglets affichent aussi **Exiger le SSO pour la connexion** : désactivez-le avant de désactiver ses fournisseurs, sinon ses utilisateurs privés ne pourront plus se connecter du tout.

## Dépannage

:::details "SSO Config not found"
Le fournisseur est désactivé, ou le lien concerne un fournisseur qui n'existe plus. Un nouveau fournisseur est désactivé au départ : modifiez-le et activez **Activé**.
:::

:::details "No teams added."
La personne ne fait pas encore partie du projet, et le fournisseur n'a aucune **Équipes** où l'ajouter. Modifiez le fournisseur et choisissez au moins une équipe, comme l'équipe des membres de votre projet.
:::

:::details "Issuer URL does not match"
L'émetteur figurant dans l'assertion de votre IdP n'est pas l'**Émetteur** du fournisseur. Copiez-le de nouveau depuis votre IdP — l'URL du realm Keycloak, le **Microsoft Entra Identifier** ou l'Identity Provider Issuer d'Okta — pour que les deux correspondent exactement.
:::

:::details "SAML Audience does not match"
La réponse a été créée pour une autre application : son audience n'est pas l'**Identifiant (Entity ID)** de ce fournisseur. Dans votre IdP, définissez l'entity ID de l'application sur l'**Identifiant (Entity ID)** indiqué dans **Voir la configuration SSO** : le **Client ID** dans Keycloak, l'**Identifier (Entity ID)** dans Entra ID, l'**Audience URI (SP Entity ID)** dans Okta. Un IdP configuré avec la seule adresse d'OneUptime comme entity ID, par exemple `https://oneuptime.com`, continue de fonctionner.
:::

:::details "SAML Recipient does not match"
La réponse a été envoyée pour une autre adresse : son recipient n'est pas la **URL de réponse** de ce fournisseur. Dans votre IdP, définissez la reply URL de l'application sur la **URL de réponse (URL du service consommateur d'assertions)** indiquée dans **Voir la configuration SSO** : l'**Assertion Consumer Service POST Binding URL** dans Keycloak, la **Reply URL (Assertion Consumer Service URL)** dans Entra ID, la **Single sign-on URL** dans Okta. "SAML Destination does not match" a la même cause et la même solution.
:::

:::details "SAML response has expired"
La réponse est arrivée à OneUptime plus tard que votre IdP ne le permet, ou plus de 10 minutes après son émission : connectez-vous de nouveau. Si cela se répète, l'horloge de votre IdP ou du serveur OneUptime est fausse ; OneUptime tolère 3 minutes d'écart entre elles. "SAML response is not valid yet" est le même problème dans l'autre sens.
:::

:::details "SAML response was already used"
Chaque réponse de votre IdP ne connecte qu'une seule fois. Revenir en arrière dans le navigateur après la connexion, ou recharger la page par laquelle votre IdP vous a fait passer, envoie de nouveau la même réponse : connectez-vous de nouveau, depuis OneUptime ou depuis votre IdP.
:::

:::details "This account is linked to someone else."
Microsoft Entra ID a connecté quelqu'un avec l'adresse e-mail d'un compte lié, via ce fournisseur, à un autre ID d'objet : une autre personne détient désormais cette adresse dans Entra ID, ou le compte Entra ID de la personne a été recréé. OneUptime refuse la connexion, pour que la personne qui détiendra ensuite l'adresse ne puisse pas utiliser le compte. Si le compte est bien celui de cette personne, retirez-la du projet puis ajoutez-la de nouveau : sa prochaine connexion liera le compte à son nouvel ID d'objet.
:::

:::details "Your identity provider did not confirm your email address."
Votre fournisseur OpenID Connect a envoyé `email_verified` à `false`, ou à une valeur qui n'est ni true ni false, donc OneUptime n'a connecté personne. Faites vérifier l'adresse chez votre fournisseur d'identité, ou marquez-la comme vérifiée chez lui, puis reconnectez-vous. [Adresses e-mail que votre fournisseur d'identité n'a pas vérifiées](#adresses-e-mail-que-votre-fournisseur-didentité-na-pas-vérifiées) indique ce qu'il faut changer dans authentik et Keycloak.
:::

:::details La connexion échoue avec une erreur de signature ou de certificat
Collez le certificat de signature actuel de l'IdP dans **Certificat public**, y compris les lignes `BEGIN CERTIFICATE` et `END CERTIFICATE`. Pour Entra ID, téléchargez le certificat **Base64**, pas le certificat brut ; pour Okta, le certificat de signature actif ; pour Keycloak, le certificat du bon realm.
:::

:::details "Encrypted SAML Responses are not supported"
OneUptime ne déchiffre pas les assertions. Désactivez le chiffrement des assertions pour l'application dans votre IdP, afin qu'il envoie une assertion signée et non chiffrée.
:::

:::details "SAML response did not include a valid email address"
OneUptime lit l'adresse e-mail dans le Name ID. Réglez le Name ID sur l'e-mail de l'utilisateur : **Name ID Format** `email` avec **Force Name ID Format** dans Keycloak, l'**Unique User Identifier (Name ID)** dans Entra ID, ou **Name ID format** `EmailAddress` et **Application username** `Email` dans Okta. L'adresse doit correspondre au compte OneUptime de la personne.
:::

:::details Entra ID : AADSTS700016
L'**Identifier (Entity ID)** dans Entra ID ne correspond pas à celui d'OneUptime. Copiez-le de nouveau depuis **Voir la configuration SSO** ; les deux valeurs doivent être identiques.
:::

:::details Okta : 404, ou une audience qui ne correspond pas
La **Single sign-on URL** dans Okta doit être exactement la **URL de réponse** d'OneUptime, et l'**Audience URI** exactement l'**Identifiant (Entity ID)** d'OneUptime. Vérifiez que les deux ont remplacé les valeurs provisoires.
:::

:::details L'utilisateur n'est pas attribué à l'application
Entra ID et Okta ne connectent que les personnes attribuées à l'application. Attribuez l'utilisateur, ou un groupe dont il fait partie.
:::

:::details Keycloak : boucle de redirection
Vérifiez que **Valid Redirect URIs** et **Assertion Consumer Service POST Binding URL** sont définis comme ci-dessus, sur le client du bon realm.
:::

## Étapes suivantes

:::cards
- [SSO global](/docs/identity/global-sso): Un seul fournisseur d'identité pour tous les projets d'une instance auto-hébergée.
- [SCIM](/docs/identity/scim): Laisser votre fournisseur d'identité ajouter et retirer des personnes automatiquement.
- [Utilisateurs, équipes et autorisations](/docs/permissions/index): Ce que les équipes rejointes par les nouveaux venus leur permettent de faire.
:::
