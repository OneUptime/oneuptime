# امنیت زنجیرهٔ تأمین

آنچه را نصب می‌کنید پیش از اجرا بررسی کنید: هر نسخهٔ OneUptime ایمیج‌ها و چارت Helm خود را امضا می‌کند، و منتشر می‌کند که هر ایمیج چه چیزهایی دارد و چه آسیب‌پذیری‌هایی در آن شناخته شده است. آن‌ها را روی رایانه‌ای که به اینترنت دسترسی دارد بررسی کنید، پیش از آنکه چیزی به شبکهٔ ایزوله منتقل شود.

:::cards
- [امضای ایمیج‌ها](#امضای-یک-ایمیج-را-تأیید-کنید): cosign از Sigstore، گره‌خورده به گردش کار انتشار OneUptime.
- [امضای چارت](#امضای-چارت-را-تأیید-کنید): کلید OneUptime، که با `helm verify` بررسی می‌شود.
- [SBOMها و خاستگاه](#sbom-و-خاستگاه-یک-ایمیج-را-بخوانید): هر ایمیج چه چیزهایی دارد، و چگونه ساخته شده است.
- [گزارش‌های آسیب‌پذیری](#گزارشهای-آسیبپذیری): آنچه در روز عرضهٔ هر ایمیج دربارهٔ آن شناخته شده بود.
:::

## آنچه هر نسخه منتشر می‌کند

| چه چیزی | کجا | چگونه بررسی‌اش کنید |
| --- | --- | --- |
| یک امضا برای هر ایمیج، Community و Enterprise Edition، در Docker Hub و GitHub Container Registry | کنار هر ایمیج در رجیستری | `cosign verify` |
| چارت Helm، امضاشده با کلید OneUptime | مخزن چارت، همراه با فایل `.prov` آن | `helm verify` |
| یک SBOM در قالب SPDX و یک تأییدیهٔ خاستگاه SLSA روی هر ایمیج | درون مانیفست هر ایمیج در رجیستری | `docker buildx imagetools inspect` |
| یک SBOM در قالب CycloneDX برای هر ایمیج و معماری | صفحهٔ نسخه در [GitHub](https://github.com/OneUptime/oneuptime/releases) | آن را بخوانید، یا در ابزاری مانند Dependency-Track بارگذاری کنید |
| یک گزارش آسیب‌پذیری Grype برای هر یک از آن SBOMها، و یک خلاصه بر اساس شدت | صفحهٔ نسخه در GitHub | آن را بخوانید |

## امضای یک ایمیج را تأیید کنید

هر ایمیج با [cosign](https://docs.sigstore.dev/cosign/system_config/installation/) و بدون کلید امضا می‌شود: گواهی امضا، گردش کار انتشار OneUptime را نام می‌برد که GitHub آن را تضمین می‌کند، و امضا در لاگ شفافیت عمومی Sigstore ثبت می‌شود. کلیدی برای دانلود وجود ندارد.

```bash
cosign verify docker.io/oneuptime/app:14.0.102 \
  --certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

این فرمان امضای تأییدشده را چاپ می‌کند و با `0` خارج می‌شود؛ هر ایمیج دیگری، یا ایمیجی که پس از امضا تغییر کرده باشد، شکست می‌خورد. همین فرمان `ghcr.io/oneuptime/app`، تگ‌های `enterprise-14.0.102` در Enterprise Edition و هر ایمیج دیگری را بررسی می‌کند. ایمیج هر پلتفرم هم، علاوه بر ایندکس چندپلتفرمی، امضا شده است، پس ایمیجی که برای یک پلتفرم ذخیره شده، همان‌طور که `air-gap.sh save` ذخیره می‌کند، با digest خود هم تأیید می‌شود.

## امضای چارت را تأیید کنید

هر نسخه چارت را با کلید OneUptime امضا می‌کند که اثر انگشت آن `83F2 C1DD F58A 0524 64C4 A172 9D87 E494 AC01 6697` است.

:::steps
### کلید را وارد کنید

```bash
curl -fsSL https://keybase.io/oneuptime/pgp_keys.asc | gpg --import
gpg --export > oneuptime-keyring.gpg
```

بررسی کنید که `gpg --list-keys` اثر انگشت بالا را نشان دهد.

### چارت را تأیید کنید

فرمان `air-gap.sh save` چارت و فایل `.prov` آن را کنار هم در پوشهٔ `chart` بسته نگه می‌دارد:

```bash
helm verify oneuptime-14.0.102.tgz --keyring oneuptime-keyring.gpg
```

این فرمان کلید امضا و هش چارت را چاپ می‌کند، و اگر چارت تغییر کرده باشد شکست می‌خورد.
:::

## SBOM و خاستگاه یک ایمیج را بخوانید

هر ایمیج یک SBOM در قالب SPDX و یک تأییدیهٔ خاستگاه SLSA با خود دارد که هنگام ساخته شدنش نوشته شده است:

```bash
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .SBOM }}'
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .Provenance }}'
```

هر نسخه در GitHub همچنین برای هر ایمیج و معماری یک SBOM در قالب CycloneDX پیوست می‌کند، با نامی مانند `app-14.0.102-linux-amd64.cdx.json`، تا بتوانید بدون دسترسی به رجیستری بخوانید که یک ایمیج چه چیزهایی دارد.

## گزارش‌های آسیب‌پذیری

هر نسخه در GitHub برای هر SBOM با قالب CycloneDX یک گزارش Grype پیوست می‌کند، با نامی مانند `app-14.0.102-linux-amd64.grype.json`، و `vulnerability-summary.md` که یافته‌های هر ایمیج را بر اساس شدت می‌شمارد. این‌ها نشان می‌دهند در روز عرضهٔ نسخه چه چیزهایی شناخته شده بود. برای دیدن آنچه امروز شناخته شده است، همان SBOM را دوباره با اسکنر خودتان اسکن کنید، برای نمونه:

```bash
grype sbom:app-14.0.102-linux-amd64.cdx.json
```

اصلاح‌های امنیتی در نسخه‌های تازه عرضه می‌شوند. OneUptime اطلاعیه‌های خود را در [GitHub](https://github.com/OneUptime/oneuptime/security/advisories) منتشر می‌کند، و [بررسی به‌روزرسانی](/docs/self-hosted/update-checks) وقتی یکی از آن‌ها بر نسخه‌ای که اجرا می‌کنید اثر بگذارد به مدیران ارشد شما خبر می‌دهد.

اسکن ایمیج `oneuptime/browser-runner` ممکن است آسیب‌پذیری‌هایی را هم نشان دهد که Firefox یا Chromium تازه‌تری آن‌ها را برطرف می‌کند. [مانیتورهای سینتتیک](/docs/monitor/synthetic-monitor) در این مرورگرها اجرا می‌شوند، که همراه Playwright می‌آیند: OneUptime تنها وقتی می‌تواند مرورگر تازه‌تری عرضه کند که Playwright آن را داشته باشد، اغلب هفته‌ها پس از آنکه Mozilla یا Google مرورگر خود را منتشر می‌کند، و آنگاه این کار را در نسخهٔ بعدی خود انجام می‌دهد. این مرورگرها تنها چیزی را باز می‌کنند که مانیتورهای سینتتیک خودتان به آن سر می‌زنند. در Kubernetes، پرابی که مانیتور سینتتیک ندارد به این ایمیج نیازی ندارد: `probes.<name>.browserRunner.enabled` را در مقادیر Helm خود روی `false` بگذارید.

## بسته را پس از انتقال بررسی کنید

فرمان `air-gap.sh push` پیش از آنکه چیزی بفرستد، هر فایل بسته را با `SHA256SUMS` آن مقایسه می‌کند، پس فایلی که در مسیر انتقال تغییر کرده باشد شناسایی می‌شود. برای بررسی دستی:

```bash
cd oneuptime-air-gap-14.0.102 && sha256sum --check SHA256SUMS
```

## گام‌های بعدی

:::cards
- [نصب ایزوله (air-gapped)](/docs/installation/air-gapped): یک نسخه را به شبکه‌ای بدون اینترنت ببرید.
- [راهنمای سخت‌سازی](/docs/self-hosted/hardening): نصب را برای شبکه‌ای مشمول مقررات محکم کنید.
- [نگاشت کنترل‌های NIST SP 800-53](/docs/self-hosted/nist-800-53): آنچه OneUptime پوشش می‌دهد، و آنچه بر عهدهٔ شما می‌ماند.
:::
