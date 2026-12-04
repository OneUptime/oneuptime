# Custom Domains for Status Pages

Serve a status page from your own domain (e.g. `status.yourcompany.com`).

## Enable Let's Encrypt

To provision certificates for custom status page domains, add these values:

| Parameter                | Description                                                        | Default | Change |
|--------------------------|--------------------------------------------------------------------|---------|:------:|
| `letsEncrypt.accountKey` | A private key generated via `openssl`, then base64-encoded.        | `` | 🚨 |
| `letsEncrypt.email`      | Email address registered with Let's Encrypt for notifications.     | `` | 🚨 |

> OneUptime must be hosted on a server that is publicly accessible for
> certificate provisioning and custom domains to work.

## Add a custom domain

### Step 1 — Add a CNAME record

Point your subdomain at your OneUptime host in your DNS provider:

```
DNS Record Type: CNAME
Host: status.yourcompany.com
Value: <your-oneuptime-host>
```

### Step 2 — Add the domain to your project

In the OneUptime dashboard, click **More** in the nav bar, then **Project
Settings**, then **Custom Domain**. Add your custom domain and verify it — the
verification code is shown on that page.

### Step 3 — Add the domain to your status page

Open **Status Pages**, click **View Status Page**, go to the status page
settings, then **Custom Domain**, and add your domain there.

Once added, your status page is reachable at your custom domain.

## Behind an ingress controller of your own

With `ingress.enabled`, the Ingress has a rule for `host` alone, so custom
domains reach OneUptime through your ingress controller only once
`ingress.hosts` has an entry without `host`, which matches every other name.
Their HTTPS then ends at your controller, which needs a certificate for each
of them. See
[Use your own ingress controller](configuration.md#use-your-own-ingress-controller).

Behind a Gateway (`gatewayApi.enabled`), the same holds with
`gatewayApi.customDomains: true`, which adds a route without names, and a
listener of your Gateway that takes them. See
[Use Gateway API](configuration.md#use-gateway-api).
