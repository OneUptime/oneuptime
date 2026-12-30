# Intégration Twilio

OneUptime auto-hébergé envoie les alertes SMS et vocales via votre propre compte Twilio, et vous payez Twilio directement. Vous enregistrez les identifiants Twilio dans le tableau de bord de OneUptime, pour un projet ou pour toute l'installation. Une installation déployée depuis du code peut à la place définir le compte de toute l'installation par des variables d'environnement, que le chart Helm et Docker Compose transmettent : voir [Définir le compte de toute l'installation par des variables d'environnement](#définir-le-compte-de-toute-linstallation-par-des-variables-denvironnement).

> [!NOTE]
> Une ancienne migration a importé une fois `TWILIO_ACCOUNT_SID`, `TWILIO_AUTH_TOKEN` et `TWILIO_PHONE_NUMBER` ; modifier ces variables ne met pas à jour les identifiants d'une installation existante. Les variables `GLOBAL_TWILIO_` ci-dessous, si.

:::cards
- [Préparer votre compte Twilio](#1-préparer-votre-compte-twilio): Les identifiants, un numéro de téléphone et les limites du compte.
- [Enregistrer les identifiants](#2-enregistrer-les-identifiants-dans-oneuptime): Pour un projet, ou pour toute l'installation.
- [Configurer l'accès réseau](#3-configurer-laccès-réseau): Ce que Twilio doit pouvoir joindre sur votre serveur, et quand.
- [Vérifier les numéros de téléphone](#5-vérifier-les-numéros-de-téléphone-des-membres-de-léquipe): Comment les numéros des membres de l'équipe sont vérifiés.
:::

## 1. Préparer votre compte Twilio

:::steps
### Copier vos identifiants

Ouvrez la [Twilio Console](https://console.twilio.com/) et copiez votre **Account SID** et votre **Auth Token**.

### Obtenir un numéro de téléphone

Obtenez un numéro de téléphone Twilio doté des capacités SMS et/ou vocales dont vous avez besoin ; la Twilio Console indique ce que chaque numéro peut faire. Utilisez le format E.164, indicatif du pays compris, pour les numéros d'expéditeur et de destinataire. Là où aucun numéro ne fait les deux, prenez-en un pour les appels et un pour les SMS : voir [Des numéros distincts pour les appels et les SMS](#des-numéros-distincts-pour-les-appels-et-les-sms).

### Vérifier les limites du compte

Vérifiez le solde du compte, les autorisations des pays de destination et les exigences d'enregistrement des expéditeurs qui s'appliquent. Les comptes d'essai ont des restrictions de destinataires, géographiques et autres qui peuvent empêcher de vraies alertes OneUptime de fonctionner ; consultez la [documentation de Twilio sur les comptes et l'essai](https://www.twilio.com/docs/usage/tutorials/how-to-use-your-free-trial-account) avant de tester. Utilisez un compte mis à niveau en production.
:::

## 2. Enregistrer les identifiants dans OneUptime

Enregistrez les identifiants pour un projet, ou une seule fois pour toute l'installation :

| | Configuration du projet | Configuration de l'installation |
| --- | --- | --- |
| Où | La carte **Configuration Twilio**, sous **Plus de paramètres**, dans **Paramètres du projet > Notifications > Canaux de notification** | **Admin Dashboard > Paramètres > Appel et SMS** |
| Qui peut la définir | **Propriétaire du projet**, **Administrateur du projet**, ou **Create Call and SMS** dans un rôle personnalisé | Un administrateur principal |
| Qui peut lire son Auth Token | **Propriétaire du projet**, **Administrateur du projet**, ou **Read Call and SMS** dans un rôle personnalisé. Les autres personnes qui voient la configuration en voient le reste ; le token est stocké chiffré | Un administrateur principal |
| Utilisée pour | Les SMS vers les membres du projet tant qu'elle est la configuration par défaut du projet pour les SMS, les appels vers eux tant qu'elle est celle par défaut pour les appels, les pages de statut auxquelles elle est attribuée et les politiques d'appels entrants qui l'utilisent | Les SMS et appels vers les membres de tout projet qui n'a pas de configuration par défaut pour eux |

Pour ajouter une configuration de projet :

:::steps
1. Allez dans **Paramètres du projet > Notifications > Canaux de notification**, puis ouvrez **Plus de paramètres**.
2. Dans **Configuration Twilio**, sélectionnez **Créer une configuration Twilio**.
3. Saisissez un nom, puis choisissez dans **Utiliser ce compte pour** ce que le compte envoie : **Appels et SMS**, **SMS uniquement** ou **Appels uniquement**. Saisissez ensuite **SID de compte Twilio**, **Jeton d'authentification Twilio** et le numéro que ce choix demande : **Numéro de téléphone principal Twilio** pour les appels, ou **Numéros de téléphone SMS Twilio** pour **SMS uniquement**. Sous **Plus de champs**, saisissez éventuellement des **Numéros de téléphone secondaires Twilio** séparés par des virgules pour d'autres pays, et des **Numéros de téléphone SMS Twilio** si vos numéros ne peuvent pas envoyer de SMS.
4. **Définir par défaut pour le projet** est activé pour la première configuration du projet : les SMS et les appels vers les membres du projet, notifications d'astreinte comprises, passent par elle dès que vous enregistrez. Désactivez-le si ce compte ne sert qu'aux pages de statut ou aux appels entrants. Une configuration ajoutée ensuite commence avec l'interrupteur désactivé : activez-le, ou choisissez **Définir par défaut pour le projet** dans le menu de la ligne de la configuration, pour y faire passer ces messages. Une requête API qui omet `isProjectDefault` est traitée de la même manière. Pour une configuration qui ne prendrait que les SMS ou que les appels, le menu dit lesquels : **Définir par défaut pour les SMS du projet** ou **Définir par défaut pour les appels du projet**.
5. Enregistrez. Un projet a une configuration par défaut pour les SMS et une pour les appels : une configuration réglée sur **SMS uniquement** et une réglée sur **Appels uniquement** peuvent donc être toutes deux par défaut, voir [Un compte pour les SMS uniquement, ou pour les appels uniquement](#un-compte-pour-les-sms-uniquement-ou-pour-les-appels-uniquement). Les pages de statut utilisent la configuration explicitement attribuée à chacune d'elles.

> [!IMPORTANT]
> **SMS** et **Appels téléphoniques** sont désactivés au départ dans chaque projet, et tant qu'ils ne sont pas activés, personne dans le projet ne peut y ajouter de numéro de téléphone. Un Propriétaire du projet, un **Administrateur de la facturation** ou une personne disposant de **Manage Billing** les active dans la carte **Canaux de notification** de la même page.
:::

Pour une configuration par défaut à l'échelle de l'installation, un administrateur peut plutôt ouvrir **Admin Dashboard > Paramètres > Appel et SMS**, choisir ce que le compte envoie, modifier les identifiants et les numéros de téléphone Twilio, puis enregistrer. Les notifications des membres utilisent cette configuration globale quand leur projet n'a pas de configuration par défaut. Gardez l'Auth Token confidentiel.

### Définir le compte de toute l'installation par des variables d'environnement

Une nouvelle installation peut démarrer avec les SMS et les appels déjà en service, sans rien configurer à la main : définissez le compte de toute l'installation par des variables d'environnement, depuis Terraform ou ce qui déploie OneUptime. Dès que `GLOBAL_TWILIO_ACCOUNT_SID` est définie, le compte est celui que décrivent les variables. Le compte enregistré dans **Admin Dashboard > Paramètres > Appel et SMS** n'est pas utilisé, et cette page affiche celui-ci en lecture seule, chaque champ avec la variable qui le définit. Laissez `GLOBAL_TWILIO_ACCOUNT_SID` vide pour configurer plutôt le compte dans l'Admin Dashboard. Les configurations des projets ne changent pas.

| Variable | Valeur Helm | Ce qu'elle contient |
| --- | --- | --- |
| `GLOBAL_TWILIO_ACCOUNT_SID` | `twilio.accountSid` | L'Account SID. C'est elle qui fait lire les autres variables à OneUptime |
| `GLOBAL_TWILIO_AUTH_TOKEN` | `twilio.authToken`, ou un Secret nommé dans `twilio.existingSecret.name` | L'Auth Token |
| `GLOBAL_TWILIO_USED_FOR` | `twilio.usedFor` | `calls-and-sms` (aussi quand elle est vide), `sms-only` ou `calls-only` |
| `GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER` | `twilio.primaryPhoneNumber` | Le numéro d'où partent les appels, avec son indicatif de pays. Inutile pour `sms-only` |
| `GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS` | `twilio.secondaryPhoneNumbers` | Facultatif, séparés par des virgules : des numéros utilisés à la place du principal pour les destinataires de leur pays |
| `GLOBAL_TWILIO_SMS_PHONE_NUMBERS` | `twilio.smsPhoneNumbers` | Les numéros, séparés par des virgules, d'où part chaque SMS. Obligatoire pour `sms-only` |
| `GLOBAL_TWILIO_CALL_VOICE` | `twilio.callVoice` | Facultatif : la voix avec laquelle parlent les appels, l'une des voix de [La voix avec laquelle parlent les appels](#la-voix-avec-laquelle-parlent-les-appels). Elle est lue avec ou sans `GLOBAL_TWILIO_ACCOUNT_SID`, et tant qu'elle est définie, **Voix des appels** dans l'Admin Dashboard l'affiche en lecture seule |
| `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` | `twilio.letProjectsChooseCallVoice` | Facultatif : `true` ou `false`, selon que chaque projet choisit ou non sa propre voix, comme dans [Les projets qui choisissent leur propre voix](#les-projets-qui-choisissent-leur-propre-voix). Elle est lue avec ou sans `GLOBAL_TWILIO_ACCOUNT_SID`, et tant qu'elle est définie, **Laisser les projets choisir la voix de leurs appels** s'affiche verrouillé dans l'Admin Dashboard |

Avec Helm, définissez-les sous `twilio` dans vos values. Pour que l'auth token ne figure pas dans les values que Helm enregistre à chaque release, placez-le dans un Secret à vous et nommez ce Secret dans `twilio.existingSecret.name` :

```bash
kubectl create secret generic oneuptime-twilio --namespace oneuptime \
  --from-literal=authToken=YOUR_TWILIO_AUTH_TOKEN
```

```yaml
twilio:
  accountSid: ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX
  usedFor: calls-and-sms
  primaryPhoneNumber: "+14155550100"
  existingSecret:
    name: oneuptime-twilio
```

Mettez les numéros de téléphone entre guillemets dans un fichier de values, et passez-les avec `--set-string` plutôt qu'avec `--set` : sans guillemets, `+14155550100` est un nombre, que le chart refuse. Le chart refuse aussi d'autres valeurs `twilio` sans `twilio.accountSid` (toutes sauf `twilio.callVoice` et `twilio.letProjectsChooseCallVoice`, qui s'appliquent quelle que soit la façon dont le compte est défini), un Account SID sans auth token, un auth token donné à la fois dans `twilio.authToken` et dans un Secret, une valeur `twilio.callVoice` qui n'est pas l'une des voix, et une valeur `twilio.letProjectsChooseCallVoice` qui n'est ni `true` ni `false`. Avec Terraform, définissez les mêmes valeurs sur un `helm_release`, l'auth token comme valeur sensible.

Avec Docker Compose, définissez les paramètres `GLOBAL_TWILIO_` dans `config.env`, puis lancez `npm run start` pour recréer les conteneurs.

OneUptime lit les variables au démarrage. Si l'une d'elles est erronée, par exemple un numéro de téléphone que OneUptime ne peut pas lire ou un auth token manquant, le compte n'envoie aucun SMS et ne passe aucun appel tant que ce n'est pas corrigé ; le journal du serveur, **Admin Dashboard > Paramètres > Appel et SMS** et la liste de contrôle de `/admin/setup` nomment la variable. Une `GLOBAL_TWILIO_CALL_VOICE` qui ne nomme aucune voix proposée par OneUptime n'empêche aucun appel : les appels parlent avec la voix par défaut du compte tant qu'elle n'est pas corrigée, et les trois mêmes endroits la nomment. Une `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` qui n'est ni `true` ni `false` ne laisse aucun projet choisir sa voix tant qu'elle n'est pas corrigée, et les trois mêmes endroits la nomment aussi. L'auth token n'est jamais affiché. Pour changer le compte, modifiez les variables et redémarrez OneUptime : l'Admin Dashboard ne le modifie pas.

### Gérer les configurations de projet avec Terraform

Une configuration de projet est aussi la ressource `oneuptime_call_and_sms_config` du [fournisseur Terraform](/docs/terraform/index), et une source de données du même nom en lit une. L'Auth Token est sensible : les plans, les journaux et les sorties ne l'affichent jamais. Passez-le dans une variable sensible :

```hcl
variable "twilio_auth_token" {
  type      = string
  sensitive = true
}

resource "oneuptime_call_and_sms_config" "production" {
  name                        = "Production Twilio"
  used_for                    = "Calls and SMS"
  twilio_account_sid          = "ACXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX"
  twilio_auth_token           = var.twilio_auth_token
  twilio_primary_phone_number = "+14155550100"
  is_project_default          = true
}
```

- **Configuration par défaut.** Terraform ne fait d'une configuration la configuration par défaut du projet qu'avec `is_project_default = true`. Si l'attribut est omis, Terraform envoie `false` : la première configuration d'un projet ne devient donc pas la configuration par défaut comme dans le tableau de bord. Définissez-le sur une seule configuration pour chaque type de message : deux configurations avec le même `used_for` qui le définissent toutes les deux se reprennent la configuration par défaut à chaque apply. OneUptime définit `is_project_default_for_sms` et `is_project_default_for_calls`, que Terraform ne fait que lire.
- **Numéros de téléphone.** Écrivez chaque numéro avec `+` et l'indicatif du pays. Les espaces, tirets, points et parenthèses entre les chiffres sont acceptés : OneUptime enregistre `+1 415 555 0100` sous la forme `+14155550100`, et Terraform y reconnaît le numéro que vous avez écrit, si bien qu'un plan n'affiche aucune modification.
- **Clé d'API.** La clé qu'utilise Terraform doit pouvoir lire l'Auth Token : **Propriétaire du projet**, **Administrateur du projet**, ou **Read Call and SMS** dans un rôle personnalisé, en plus de créer et de modifier des configurations. Avec une clé qui ne le peut pas, la lecture de la configuration échoue, et l'erreur indique qui peut lire le token.
- **Références.** Le `call_sms_config_id` d'une page de statut et le `project_call_sms_config_id` d'une politique d'appels entrants prennent l'`id` de la configuration.

### Des numéros distincts pour les appels et les SMS

Un numéro Twilio peut passer des appels et envoyer des SMS, ou seulement l'un des deux, et dans certains pays aucun numéro ne fait les deux : les numéros nationaux peuvent être réservés à la voix, tandis que les SMS nécessitent un numéro mobile. Une configuration, celle d'un projet ou celle de l'installation, peut lister des numéros pour les SMS sous **Plus de champs** :

| Champ | Ce qui part de ce numéro |
| --- | --- |
| **Numéro de téléphone principal Twilio** | Les appels, et les SMS tant qu'aucun numéro SMS n'est listé |
| **Numéros de téléphone secondaires Twilio** | Les appels, et les SMS tant qu'aucun numéro SMS n'est listé, vers les destinataires du pays de chaque numéro |
| **Numéros de téléphone SMS Twilio** | Chaque SMS, une fois listés : depuis le numéro du pays du destinataire, sinon depuis le premier |

Si votre numéro ne peut que passer des appels, gardez-le comme **Numéro de téléphone principal Twilio** et saisissez un numéro qui peut envoyer des SMS, comme un numéro mobile, dans **Numéros de téléphone SMS Twilio**. Dès qu'une configuration liste des numéros SMS, aucun SMS ne part plus de ses autres numéros : listez donc chaque numéro qui doit envoyer des SMS.

Une configuration sans numéros SMS envoie les SMS depuis les mêmes numéros que les appels, comme avant. **Envoyer un SMS de test** et **Envoyer un appel de test** partent du numéro qu'utiliserait un vrai SMS ou un vrai appel vers le même destinataire. Si Twilio refuse un SMS avec l'erreur 21606, le numéro ne peut pas envoyer de SMS : ajoutez-en un qui le peut dans **Numéros de téléphone SMS Twilio**.

> [!NOTE]
> Les numéros qui peuvent envoyer des SMS, et l'obligation d'enregistrer d'abord un expéditeur, varient d'un pays à l'autre : là où l'enregistrement est obligatoire, un SMS envoyé depuis un numéro non enregistré peut être bloqué ou signalé comme spam. Avant de compter sur un numéro, consultez [les directives SMS de Twilio](https://www.twilio.com/en-us/guidelines/sms) pour chaque pays vers lequel vous envoyez.

### Un compte pour les SMS uniquement, ou pour les appels uniquement

Un compte que vous gardez pour les SMS uniquement, ou pour les appels uniquement, n'a besoin d'aucun numéro pour l'autre usage. Choisissez-le dans **Utiliser ce compte pour**, et le formulaire ne demande que les numéros dont ce choix a besoin :

| Choix | Numéros nécessaires | Ce qu'il n'envoie jamais |
| --- | --- | --- |
| **Appels et SMS** | **Numéro de téléphone principal Twilio** | Rien |
| **SMS uniquement** | **Numéros de téléphone SMS Twilio** | Les appels |
| **Appels uniquement** | **Numéro de téléphone principal Twilio** | Les SMS |

Un projet a une configuration par défaut pour les SMS et une pour les appels, et une configuration est celle par défaut pour ce qu'elle envoie. Dans le menu de ligne d'une configuration, **Définir par défaut pour les SMS du projet** ou **Définir par défaut pour les appels du projet** en fait la configuration par défaut pour ce qu'elle envoie et laisse l'autre telle quelle, si bien qu'une configuration réglée sur **SMS uniquement** et une réglée sur **Appels uniquement** peuvent être toutes deux par défaut. Une configuration réglée sur **Appels et SMS** prend les deux. La colonne **Valeur par défaut du projet** indique pour quoi chaque configuration est celle par défaut, et **Ne plus utiliser par défaut pour le projet** dans le menu de ligne y met fin.

Ce qu'aucune configuration par défaut n'envoie part comme il partirait sans configuration : tant que la seule configuration par défaut est réglée sur **SMS uniquement**, les appels aux membres du projet passent par la configuration de toute l'installation. Si aucune configuration ne peut envoyer un message, le journal du message indique que la configuration du projet ne sert pas à cela, et qui peut le changer.

Les pages de statut ne proposent que les configurations qui envoient des SMS, et **Envoyer un SMS de test** et **Envoyer un appel de test** n'apparaissent que pour ce qu'une configuration envoie. Toute configuration existante est réglée sur **Appels et SMS**, comme avant. Dans l'API et Terraform, le choix est le champ `usedFor`, et une configuration sans les numéros que son choix demande est refusée.

### La voix avec laquelle parlent les appels

Les appels parlent avec la voix que votre compte Twilio utilise par défaut : la voix Basic gratuite de Twilio, sauf si vous en avez choisi une autre dans la Twilio Console. Selon Twilio, ses voix Basic ne sont pas destinées à une utilisation en production, donc chaque compte peut parler à la place avec l'une de ces voix neuronales. Choisissez celle du compte de toute l'installation dans la carte **Voix des appels**, sous **Admin Dashboard > Paramètres > Appel et SMS**, et celle d'une configuration de projet dans **Voix des appels**, sous **Plus de champs**. Pour définir celle du compte de toute l'installation depuis du code, utilisez `GLOBAL_TWILIO_CALL_VOICE` (`twilio.callVoice` avec Helm) : voir [Définir le compte de toute l'installation par des variables d'environnement](#définir-le-compte-de-toute-linstallation-par-des-variables-denvironnement).

| Voix | Fournisseur | Comment elle sonne |
| --- | --- | --- |
| `Polly.Joanna-Neural` | Amazon Polly | Anglais américain, voix féminine |
| `Polly.Matthew-Neural` | Amazon Polly | Anglais américain, voix masculine |
| `Polly.Amy-Neural` | Amazon Polly | Anglais britannique, voix féminine |
| `Polly.Brian-Neural` | Amazon Polly | Anglais britannique, voix masculine |
| `Google.en-US-Neural2-F` | Google | Anglais américain, voix féminine |
| `Google.en-US-Neural2-J` | Google | Anglais américain, voix masculine |

Chaque appel passé par le compte parle avec cette voix : les appels d'astreinte et la réponse à la touche sur laquelle vous appuyez, le message laissé sur la messagerie vocale, les codes de vérification, **Envoyer un appel de test** et les messages d'accueil d'une politique d'appels entrants. Avec ces voix, un numéro comme `INC-42` est épelé en SSML, ce qui sonne plus naturel que les lettres espacées que reçoivent les autres voix. Twilio facture ces voix au compte qui passe l'appel : $0.0032 par tranche de 100 caractères en novembre 2026, moins de 3 cents US pour un appel d'astreinte, dans n'importe quelle langue. Voir [la tarification des appels vocaux de Twilio](https://www.twilio.com/en-us/voice/pricing/us). Laissez **Voix des appels** vide pour garder la voix par défaut du compte. Dans l'API et Terraform, la voix est le champ `twilioCallVoice`, et une voix absente du tableau est refusée.

#### Les appels dans d'autres langues

L'appel d'astreinte vers quelqu'un qui utilise OneUptime dans une autre langue est dans cette langue quand le compte parle avec l'une des voix ci-dessus : ses mots sont écrits dans cette langue, et une voix de cette langue les dit, une voix de femme si celle du compte est une voix de femme, et une voix d'homme si c'est une voix d'homme. L'invite, les détails répétés quand aucune touche n'est pressée, la réponse à une mauvaise touche et les réponses aux touches sont tous dans cette langue, et les touches restent 1 et 2. Voici les voix, tirées de la liste des voix neuronales de Twilio, vérifiées le 27 novembre 2026 ; elles coûtent ce que coûtent les voix ci-dessus :

| Langue | Voix de femme | Voix d'homme |
| --- | --- | --- |
| Allemand | `Polly.Vicki-Neural` | `Polly.Daniel-Neural` |
| Français | `Polly.Lea-Neural` | `Polly.Remi-Neural` |
| Espagnol | `Polly.Lucia-Neural` | `Polly.Sergio-Neural` |
| Italien | `Polly.Bianca-Neural` | `Polly.Adriano-Neural` |
| Portugais | `Polly.Camila-Neural` | `Polly.Thiago-Neural` |
| Néerlandais | `Polly.Laura-Neural` | `Google.nl-NL-Wavenet-G` |
| Danois | `Polly.Sofie-Neural` | `Google.da-DK-Wavenet-G` |
| Norvégien | `Polly.Ida-Neural` | `Google.nb-NO-Wavenet-G` |
| Suédois | `Polly.Elin-Neural` | `Google.sv-SE-Wavenet-G` |
| Russe | `Google.ru-RU-Wavenet-A` | `Google.ru-RU-Wavenet-B` |
| Japonais | `Polly.Kazuha-Neural` | `Polly.Takumi-Neural` |
| Coréen | `Polly.Seoyeon-Neural` | `Google.ko-KR-Neural2-C` |
| Chinois simplifié | `Polly.Zhiyu-Neural` | `Google.cmn-CN-Wavenet-B` |
| Chinois traditionnel | `Google.cmn-TW-Wavenet-A` | `Google.cmn-TW-Wavenet-B` |
| Hindi | `Polly.Kajal-Neural` | `Google.hi-IN-Neural2-B` |
| Arabe | `Google.ar-XA-Wavenet-A` | `Google.ar-XA-Wavenet-B` |
| Persan | Aucune : les appels sont en anglais | Aucune : les appels sont en anglais |

Ni Amazon Polly ni Google n'ont de voix persane, donc un appel vers quelqu'un qui utilise OneUptime en persan est en anglais, comme tout appel passé par un compte qui garde sa voix par défaut, qui ne parle que l'anglais. Le journal d'un appel garde ce que l'appel a dit, dans la langue où il l'a dit. L'appel qui vérifie un numéro de téléphone est lui aussi dans la langue de la personne à qui appartient le numéro : il dit son code chiffre par chiffre, avec une pause entre les chiffres, trois fois. Il en va de même pour **Envoyer un appel de test** et l'appel de test sous **Admin Dashboard > Paramètres > Appel et SMS**, dans la langue de la personne qui les envoie. Les messages d'accueil d'une politique d'appels entrants sont dits dans la langue dans laquelle son équipe indique qu'ils sont écrits, par la voix de cette langue du même type que celle du compte : voir [Les messages dans votre langue](/docs/on-call/incoming-call-policy#les-messages-dans-votre-langue). Par votre propre [Passerelle SMS et appels](/docs/self-hosted/sms-and-call-gateway), un appel reçoit ses mots en anglais et dans la langue de la personne, persan compris, et votre passerelle choisit la voix.

#### Les projets qui choisissent leur propre voix

Sur une installation auto-hébergée, un administrateur principal peut laisser chaque projet choisir la voix de ses appels passés par le compte de toute l'installation : activez **Laisser les projets choisir la voix de leurs appels** dans la carte **Voix des projets**, sous **Admin Dashboard > Paramètres > Appel et SMS**. Un **Propriétaire du projet** ou un **Administrateur du projet** la choisit ensuite dans la carte **Voix des appels** sous **Plus de paramètres** dans **Paramètres du projet > Notifications > Canaux de notification**, et un projet qui n'en choisit aucune parle avec la voix de l'installation. Twilio facture la voix de chaque projet au compte de toute l'installation, c'est pourquoi l'interrupteur est désactivé au départ, et le désactiver remet chaque projet sur la voix de l'installation. OneUptime Cloud ne le propose pas : choisissez une voix avec une configuration de projet à vous. Dans l'API, la voix est le champ `callVoice` du projet, qui est refusé tant que l'interrupteur est désactivé. Pour définir l'interrupteur depuis du code, définissez `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` (`twilio.letProjectsChooseCallVoice` avec Helm) à `true` ou `false` : tant qu'elle est définie, l'interrupteur s'affiche verrouillé, avec le nom de la variable, et ne se modifie que là.

### Messagerie vocale des appels d'astreinte

Pour Twilio, un appel auquel la messagerie vocale répond est décroché, comme un appel auquel une personne répond. Chaque appel d'astreinte demande donc à Twilio, en arrière-plan, si une personne ou la messagerie vocale a répondu, avec la [détection de répondeur](https://www.twilio.com/docs/voice/answering-machine-detection) : une personne qui décroche entend l'alerte tout de suite. Un appel auquel la messagerie vocale répond compte comme non décroché, comme un appel qui sonne sans réponse, et l'alerte continue comme pour un appel manqué. Dès que l'annonce se termine, OneUptime laisse un court message avec ce que disait l'appel. Le journal de l'appel indique si un message a été laissé, tout comme le fil de l'incident : « Nitin Kumar did not answer the phone call from on-call policy Payments at Level 1 of 3. It went to voicemail, and a message was left. »

Twilio facture la détection de répondeur pour chaque appel décroché qu'il vérifie, au compte qui passe l'appel : le compte de toute l'installation, ou la configuration propre au projet. Elle est activée pour chaque projet. Pour la désactiver, désactivez **Messagerie vocale des appels d'astreinte** sous **Plus de paramètres** dans **Paramètres du projet > Notifications > Canaux de notification** : un appel auquel la messagerie vocale répond compte alors comme décroché, comme avant. **Envoyer un appel de test** et les appels entrants ne sont jamais vérifiés. Comme l'issue des appels, elle a besoin que Twilio puisse joindre votre serveur : voir la section suivante.

## 3. Configurer l'accès réseau

L'envoi fonctionne avec un accès sortant seul. Les mises à jour de livraison, l'issue des appels, l'acquittement par clavier et les appels entrants exigent que Twilio puisse joindre votre serveur.

```mermaid title="Envois sortants, callbacks entrants"
sequenceDiagram
    participant O as OneUptime
    participant T as Twilio
    participant P as Téléphone de l'intervenant
    O->>T: Envoie un SMS ou<br/>lance un appel
    T->>P: SMS ou appel vocal
    T-->>O: Callback du statut<br/>de livraison du SMS
    P->>T: Appuie sur 1 pour acquitter
    T-->>O: Callback de la<br/>saisie au clavier
```

Un déploiement privé a besoin de la résolution DNS et d'un accès HTTPS sortant sur TCP 443 vers Twilio pour soumettre les SMS et les appels. Twilio recommande d'autoriser le HTTPS sortant vers `*.twilio.com`, car ses adresses d'API sont dynamiques ; voir [les adresses IP de Twilio](https://help.twilio.com/articles/115015934048-All-About-Twilio-IP-Addresses). Appliquez cela au trafic sortant de la charge de travail de l'application OneUptime, y compris les NetworkPolicies Kubernetes et les pare-feu externes.

L'accès entrant dépend de la fonctionnalité :

| Fonctionnalité | Twilio doit-il joindre OneUptime ? |
| --- | --- |
| Envoi de SMS | Non. Les mises à jour du statut de livraison ont toutefois besoin d'un callback. |
| Un simple appel vocal de test | Non. OneUptime fournit les instructions vocales avec la requête API sortante. |
| Savoir si un appel d'astreinte a été décroché | Oui. Twilio indique comment chaque appel s'est terminé, et si une personne ou la messagerie vocale a répondu, pour que le fil de l'incident puisse dire quand quelqu'un n'a pas répondu. Les appels partent quand même sans cela. |
| Appuyer sur 1 pour acquitter une alerte d'astreinte | Oui. Twilio transmet la saisie au clavier à OneUptime. |
| Politiques d'appels entrants | Oui. Twilio demande les instructions d'appel et signale les résultats de numérotation. |

Voici les chemins externes, via la passerelle Nginx de OneUptime. Les paramètres varient d'une notification à l'autre :

| Méthode | Chemin | Rôle |
| --- | --- | --- |
| POST | `/notification/sms/status-callback/:smsLogId/:token` | Statut de livraison du SMS |
| POST | `/notification/call/status-callback/:callLogId/:token` | Issue de l'appel |
| POST | `/notification/call/amd-callback/:callLogId/:token` | Si une personne ou la messagerie vocale a répondu à un appel d'astreinte |
| POST | `/api/user-notification-log-timeline/call/gather-input/:itemId?token=...` | Acquittement par clavier |
| POST | `/notification/incoming-call/voice` | Instructions facultatives des appels entrants |
| POST | `/notification/incoming-call/dial-status/:callLogId/:callLogItemId` | Résultats facultatifs du routage des appels entrants |
| POST | `/notification/incoming-call/ended` | Fin facultative d'un appel entrant |

OneUptime génère automatiquement les URL des SMS, de l'issue des appels et de l'acquittement. Ne remplacez pas leurs jetons par une URL de webhook statique. Pour les appels entrants, suivez [les politiques d'appels entrants](/docs/on-call/incoming-call-policy), qui configurent le webhook du numéro quand vous rattachez un numéro.

Twilio exige des [URL de webhook joignables publiquement](https://www.twilio.com/docs/usage/webhooks/webhooks-overview). Utilisez un certificat TLS reconnu publiquement et préservez à travers les proxys l'hôte, le protocole, le chemin, les paramètres de requête, le corps et l'en-tête `X-Twilio-Signature` d'origine. Chaque callback du tableau vérifie la signature de Twilio, faite avec l'Auth Token du compte Twilio qui a envoyé le SMS ou passé l'appel : la configuration Twilio du projet ou le compte de toute l'installation. Les callbacks de livraison des SMS, d'issue des appels et de messagerie vocale vérifient aussi le jeton de leur URL, et l'acquittement par clavier le jeton signé de sa requête : la signature montre qu'une requête vient de Twilio, et le jeton de quel SMS ou de quel appel il s'agit. Un callback dont la signature ne correspond pas est refusé avec un 403 et ne change rien. N'exposez pas les jetons dans des journaux partagés ou des captures d'écran. Voir [la sécurité des webhooks Twilio](https://www.twilio.com/docs/usage/webhooks/webhooks-security).

> [!IMPORTANT]
> Twilio signe l'URL exacte qu'il appelle et chaque paramètre qu'il envoie : OneUptime refuse donc un callback qu'un proxy a modifié en chemin, et les statuts de livraison des SMS, l'issue des appels et l'acquittement par clavier ne se mettent plus à jour. Vérifiez que chaque proxy entre Twilio et OneUptime transmet le chemin, la chaîne de requête, le corps et l'en-tête `X-Twilio-Signature` sans les modifier, et sans redirection. OneUptime vérifie la signature avec l'URL que génèrent `HOST` et `HTTP_PROTOCOL`, et avec celle que nomment les en-têtes `Host`, `X-Forwarded-Host` et `X-Forwarded-Proto` de la requête : il suffit que l'une des deux soit l'URL publique que Twilio a appelée. Quand il refuse un callback, le journal du serveur contient une ligne dont le message commence par `Twilio callback refused` et qui dit pourquoi, sans les jetons ni l'Auth Token, à tous les niveaux de journalisation sauf si la journalisation est désactivée. Chaque type de callback donne au plus une telle ligne par minute, avec le nombre de callbacks de ce type refusés : un proxy qui casse tous les callbacks n'inonde donc pas le journal.

Santé OneUptime, dans l'Admin Dashboard, indique quand les callbacks de Twilio sont refusés ou n'arrivent pas, tout comme le doctor. « Callbacks Twilio refusés » est un constat pour chaque type de callback que OneUptime a refusé au cours de la dernière journée : appuis sur le clavier, statuts d'appel, rapports de répondeur ou statuts de livraison des SMS. Il indique combien ont été refusés, quand a eu lieu le dernier refus et pourquoi, sans les jetons ni l'Auth Token, et il disparaît un jour après le dernier refus : un callback de ce type accepté entre-temps ne le fait pas disparaître, car les callbacks d'un projet peuvent encore être refusés pendant que ceux des autres passent. « Les callbacks Twilio n'atteignent pas ce serveur » indique que 10 SMS et appels ou plus envoyés par Twilio au cours de la dernière journée attendent leur statut depuis plus de 30 minutes, et qu'aucun callback n'est arrivé après l'envoi du plus récent d'entre eux : les SMS restent sur Envoi en cours et les appels sur Appel en cours. Il disparaît dès que des callbacks arrivent de nouveau. Chacun est un avertissement, et un point à corriger tant que des appels d'astreinte passent par Twilio, puisque l'acquittement par la touche 1 ne fonctionne alors pas. Un appui sur le clavier refusé est toujours un point à corriger : c'était un intervenant qui acquittait. Des callbacks refusés désignent un proxy qui les modifie, ou un hôte, un protocole ou un Auth Token qui a changé entre un envoi et ses callbacks, comme l'indique la note ci-dessus. Des callbacks qui n'arrivent jamais désignent un serveur que Twilio ne peut pas joindre : publiez-le comme le montre la section suivante. Le paquet de support contient les comptes, pour chaque type de callback, et le nombre de SMS et d'appels encore en attente.

### Publier les callbacks depuis un déploiement privé

:::steps
1. Publiez le DNS de votre nom d'hôte OneUptime, par exemple `oneuptime.example.com`, en le faisant pointer vers un proxy inverse ou un équilibreur de charge accessible depuis Internet. Autorisez le TCP 443 entrant et configurez un certificat reconnu publiquement avec sa chaîne complète. Une IP privée, un DNS uniquement interne ou la connexion VPN d'un administrateur ne donnent pas accès à Twilio.
2. Donnez à cette passerelle une route réseau vers l'ingress privé de OneUptime, directement ou via votre propre VPN de site à site ou lien privé. Autorisez le port du service en amont. Un service Kubernetes `ClusterIP` a besoin d'un ingress joignable ou d'une autre route depuis la passerelle. Gardez les bases de données et les autres services internes privés.
3. Ne publiez que les chemins de callback du tableau ci-dessus que vous utilisez. Faites-les passer par la passerelle Nginx de OneUptime, qui fait correspondre le préfixe externe `/notification` à l'application. Conservez `/api` sur la route d'acquittement par clavier. Préservez la méthode HTTP et les données de la requête ; ne redirigez pas vers une autre URL. Préservez le `Host` public et définissez sur votre proxy des en-têtes de transfert de confiance pour l'hôte public et le schéma HTTPS.
4. Exemptez ces routes du SSO navigateur, des CAPTCHA et des pages de connexion du proxy. Laissez activée l'authentification des callbacks de OneUptime. Limitez l'accès à l'origine privée à la passerelle et aux clients internes autorisés.
5. Définissez `HOST=oneuptime.example.com` et `HTTP_PROTOCOL=https` dans le `config.env` de Docker Compose, ou `host: oneuptime.example.com` et `httpProtocol: https` dans les valeurs Helm. Appliquez la modification du déploiement et attendez que l'application redémarre. Ces paramètres génèrent des URL ; ils ne créent ni DNS, ni certificats, ni règles de pare-feu. OneUptime n'a pas de paramètre distinct de nom d'hôte pour les callbacks Twilio. Si le nom d'hôte change, mettez aussi à jour le webhook des numéros de téléphone Twilio existants.
:::

Le tableau de bord peut rester sur un ingress privé : avec un DNS scindé, les employés résolvent le même nom d'hôte vers cet ingress via le réseau de l'entreprise ou le VPN, tandis que Twilio le résout vers la passerelle. Servez sur les deux chemins un certificat valide pour ce nom d'hôte. Les [paramètres d'accès aux réseaux privés](/docs/self-hosted/private-network-access) de OneUptime régissent les requêtes sortantes vers les services internes ; `ALLOW_PRIVATE_NETWORK_WEBHOOKS` ne publie aucun point de terminaison entrant.

### Restrictions d'IP et déploiements sans accès entrant

Les adresses sources ordinaires des webhooks de Twilio changent : n'utilisez donc pas les plages d'IP SIP ou média comme liste d'autorisation des callbacks. Les éditions de Twilio éligibles proposent [Static Proxy for Webhooks](https://www.twilio.com/docs/iam/twilio-editions/twilio-static-proxy). Vérifiez l'éligibilité de votre édition et les produits pris en charge, et configurez votre pare-feu avec les plages publiées actuelles de Twilio ; continuez à valider les callbacks même en l'utilisant.

> [!WARNING]
> Si une politique interdit les connexions entrantes, l'envoi de SMS et la simple lecture vocale intégrée peuvent fonctionner avec le HTTPS sortant. Les mises à jour de livraison des SMS, l'issue des appels, l'acquittement par clavier et le routage des appels entrants ne peuvent pas fonctionner sans callbacks joignables. Une installation complètement déconnectée ne peut pas utiliser Twilio.

Pour le développement, le [guide de test des webhooks](https://www.twilio.com/docs/usage/webhooks/webhook-testing) de Twilio décrit l'usage d'un tunnel public : faites-le aboutir à un proxy qui n'autorise que les routes nécessaires, configurez le nom d'hôte obtenu comme ci-dessus, et arrêtez-le après les tests. Un tunnel ouvre tout de même un accès entrant.

## 4. Tester séparément la livraison et les callbacks

:::steps
1. Depuis l'extérieur du réseau de l'entreprise et du VPN, vérifiez que le nom d'hôte des callbacks se résout vers la passerelle publique et présente un certificat TLS valide. Un GET dans le navigateur ne teste pas ces callbacks POST.
2. Utilisez **Envoyer un SMS de test** et **Envoyer un appel de test** sur la configuration Twilio du projet. Confirmez la réception sur le téléphone de destination. Les deux exigent l'autorisation d'ajouter des configurations Twilio : **Propriétaire du projet**, **Administrateur du projet**, ou **Create Call and SMS** et **Read Call and SMS** dans un rôle personnalisé. Une personne peut envoyer 20 tests par heure, alertes de test comprises.
3. Configurez le contact SMS ou appel vérifié de l'utilisateur et ses règles de notification, puis déclenchez une alerte d'astreinte contrôlée. Appuyez sur 1 et confirmez l'acquittement dans OneUptime. Si vous utilisez des politiques d'appels entrants, appelez le numéro configuré et vérifiez son routage et son journal d'appels.
4. Confirmez le statut de livraison des SMS dans OneUptime, sous [Journaux de notification](/docs/notifications/notification-logs), et dans les journaux de messages de Twilio. Un envoi accepté n'est pas une preuve de livraison ; [Twilio signale les changements de statut ultérieurs par des callbacks](https://www.twilio.com/docs/messaging/guides/track-outbound-message-status).
:::

Pour le compte de toute l'installation, le SMS de test de la page Configuration du serveur de l'Admin Dashboard attend jusqu'à 20 secondes que Twilio dise comment le SMS s'est terminé. Il indique que le SMS a été livré, ou qu'il ne l'a pas été et pourquoi : par exemple l'erreur Twilio 30034 quand le numéro d'envoi n'est pas enregistré pour A2P 10DLC, ce qu'exigent les opérateurs américains. Quand Twilio ne dit rien dans ce délai, il indique que Twilio a accepté le SMS, comme avant.

L'Admin Dashboard suit aussi ce que disent les callbacks de Twilio des SMS et des appels du compte de toute l'installation une fois que Twilio les a acceptés. Il indique que les SMS échouent quand cinq d'entre eux se terminent non livrés en moins d'une heure pour une raison qui tient au numéro d'envoi ou au compte, comme 30034, ou quand ils se terminent non livrés sans raison claire vers trois numéros ou plus. La raison donne le code d'erreur de Twilio et ce qu'il signifie : pour 30034, enregistrez le numéro d'envoi pour A2P 10DLC dans la console Twilio. Un téléphone éteint ou qui ne peut pas recevoir de SMS ne compte pas. Les SMS sont de nouveau indiqués comme fonctionnant dès qu'un SMS de ce numéro est livré : des SMS que Twilio continue d'accepter n'y mettent pas fin. Quand les opérateurs de destination les ont refusés, comme pour 30034, le SMS livré doit aller vers un numéro du même indicatif de pays, comme +1 pour les États-Unis et le Canada : un SMS livré dans un autre pays n'y met pas fin. Les SMS et les appels passés par la propre configuration Twilio d'un projet ne changent jamais ce qu'indique l'Admin Dashboard. Une fois par jour, et dans les cinq minutes qui suivent l'enregistrement des paramètres, OneUptime lit aussi le compte de toute l'installation auprès de Twilio, sans rien envoyer. Quand Twilio refuse son Account SID et son Auth Token (erreur Twilio 20003), ou indique que le compte est suspendu ou fermé, les SMS et les appels sont indiqués comme en échec, dans les mots de Twilio, jusqu'à ce qu'une vérification ou un SMS ultérieur passe, et la page Configuration du serveur indique quand les identifiants ont été vérifiés pour la dernière fois.

| Symptôme | Où regarder |
| --- | --- |
| Rien n'est envoyé | Les identifiants, les capacités du numéro, les restrictions du compte et la connectivité sortante. |
| Twilio refuse les SMS avec l'erreur 21606 | Le numéro ne peut pas envoyer de SMS. Ajoutez-en un qui le peut dans **Numéros de téléphone SMS Twilio** : voir [Des numéros distincts pour les appels et les SMS](#des-numéros-distincts-pour-les-appels-et-les-sms). |
| Les appels ou les SMS passent par un autre compte que celui du projet | Aucune configuration n'est celle par défaut du projet pour eux : la colonne **Valeur par défaut du projet** indique pour quoi chaque configuration est celle par défaut. Voir [Un compte pour les SMS uniquement, ou pour les appels uniquement](#un-compte-pour-les-sms-uniquement-ou-pour-les-appels-uniquement). |
| Le SMS ou l'appel arrive, mais son statut ou l'acquittement ne se met pas à jour | L'URL de callback et les journaux de l'ingress public. Le [guide de Twilio sur les échecs de récupération HTTP](https://www.twilio.com/docs/api/errors/11200) aide à diagnostiquer les callbacks injoignables, les problèmes TLS et les erreurs HTTP. Un 403 signifie que OneUptime a refusé le callback : le journal du serveur dit pourquoi, dans une ligne dont le message commence par `Twilio callback refused`, au plus une fois par minute pour chaque type de callback. Santé OneUptime, dans l'Admin Dashboard, indique quand des callbacks sont refusés ou n'arrivent pas. |

Un appel de test réussi ne prouve pas à lui seul que les callbacks sont joignables.

### Quand la configuration d'un projet cesse d'envoyer

Les SMS et les appels destinés aux membres d'un projet passent par sa configuration par défaut et ne se replient jamais sur le compte de toute l'installation : une configuration dont le compte Twilio les refuse, par exemple après la rotation de son **Auth Token** ou la suspension du compte, les arrête donc. OneUptime conserve la façon dont se sont passés les messages envoyés par chaque configuration de projet, et indique quand elle cesse de fonctionner :

- La colonne **Statut** du tableau **Configuration Twilio** indique **En échec**, depuis quand, et ce qui s'est arrêté : les SMS, les appels ou les deux. Pour une erreur Twilio que OneUptime connaît, elle indique ce que signifie l'erreur et ce qu'il faut faire, et les propres mots de Twilio et son code d'erreur figurent sous **Détails**. Seuls un **Propriétaire du projet**, un **Administrateur du projet** ou une personne disposant de **Read Call and SMS** dans un rôle personnalisé voient la colonne.
- **Santé de la configuration** liste la configuration sous **Les alertes n'arriveront pas**, et **Ouvrir la configuration Twilio** ouvre son tableau.
- Les Propriétaires du projet reçoivent un e-mail chaque fois qu'elle commence à échouer.
- Les panneaux qui indiquent si les alertes peuvent joindre les membres du projet par SMS ou par appel, comme la configuration guidée de l'astreinte, indiquent qu'elles ne le peuvent pas, sur OneUptime Cloud aussi.

Le refus d'un seul destinataire, comme un numéro qui n'existe pas (erreur Twilio 21211), ne dit rien de la configuration et la laisse telle quelle. Twilio qui demande de ralentir, une erreur du côté de Twilio, ou aucune réponse de Twilio ne la marquent en échec qu'une fois que cela a duré 15 minutes. Le prochain SMS ou appel qui part par elle, test compris, efface tout cela, tout comme l'enregistrement de son compte, de son Auth Token, de ses numéros ou de ce à quoi elle sert.

## 5. Vérifier les numéros de téléphone des membres de l'équipe

Ajouter un numéro de téléphone pour les SMS ou les appels envoie son code de vérification immédiatement, et la boîte de dialogue de vérification s'ouvre. Elle indique quand le code a été envoyé et jusqu'à quand il est valable, et envoie un nouveau code sur demande, au plus une fois par minute. Rien n'a besoin d'être renvoyé avant la vérification.

Quand aucun code ne peut être envoyé, la boîte de dialogue en donne la raison au lieu de prétendre qu'un code a été envoyé : par exemple, qu'aucun compte Twilio n'est configuré, tant qu'il n'existe ni configuration par défaut du projet ni la configuration de l'installation ci-dessus. Un numéro dont le premier code ne peut pas être envoyé n'est pas ajouté, et le formulaire en indique la raison, comme un pays de destination refusé par Twilio.

Un numéro vérifié pour les SMS l'est aussi pour les appels, sans second code. La vérification par appel ne vérifie pas les SMS, car un numéro qui reçoit des appels, comme une ligne fixe, ne peut pas toujours recevoir de SMS. Si Twilio accepte un code qui n'arrive jamais, le journal SMS du projet en montre le statut de livraison.

Le SMS qui contient le code est dans la langue dans laquelle la personne utilise OneUptime, comme l'appel, avec le code à la fin en chiffres simples. Il tient en un seul SMS dans toutes les langues : un SMS écrit en lettres latines part dans l'alphabet GSM-7, donc quelques accents, comme le ó de l'espagnol, sont omis, et un SMS dans une autre écriture, comme le russe ou le japonais, part en Unicode.

Un administrateur principal peut laisser l'astreinte joindre un numéro pour les SMS ou les appels qu'un **Propriétaire du projet** ou un **Administrateur du projet** a ajouté pour un coéquipier, avant que son propriétaire ne le vérifie : activez **Autoriser l'appel des numéros ajoutés par un administrateur avant vérification** dans la carte **Vérification des numéros ajoutés par un administrateur**, sous **Plus de paramètres** dans **Admin Dashboard > Paramètres > Appel et SMS**. Aucun code n'est alors envoyé quand un tel numéro est ajouté, et il peut figurer sans attendre dans une étape de Comment me joindre de la personne, marqué non vérifié jusqu'à ce qu'elle le vérifie : voir [Les règles d'un coéquipier](/docs/notifications/on-call-rules#les-règles-dun-coéquipier). L'interrupteur est désactivé au départ, et tant qu'il l'est, l'astreinte ne joint un numéro qu'une fois que son propriétaire l'a vérifié. OneUptime Cloud ne le propose pas.

## Étapes suivantes

:::cards
- [Politique d'appels entrants](/docs/on-call/incoming-call-policy): Permettre aux appelants de joindre vos ingénieurs d'astreinte via un numéro Twilio.
- [Règles d'escalade](/docs/on-call/escalation-rules): Décider qui est alerté à chaque niveau, par SMS, appel ou toute autre méthode.
- [Passerelle SMS et appels](/docs/self-hosted/sms-and-call-gateway): Envoyer les SMS et les appels par votre propre fournisseur au lieu de Twilio.
- [SMTP](/docs/emails/smtp): Envoyer aussi les e-mails par votre propre serveur de messagerie.
- [Accès aux réseaux privés](/docs/self-hosted/private-network-access): Permettre aux flux de travail et aux webhooks de joindre des outils internes.
- [Métriques de distribution des notifications](/docs/self-hosted/notification-delivery-metrics): Mesurer combien de SMS et d'appels atteignent Twilio et le téléphone.
:::
