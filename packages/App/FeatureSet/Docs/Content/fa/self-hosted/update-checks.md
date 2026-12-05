# بررسی‌های به‌روزرسانی و امنیت

یک OneUptime خودمیزبان روزی یک بار از GitHub می‌پرسد که آیا نسخهٔ تازه‌تری منتشر شده است، و آیا اطلاعیهٔ امنیتی‌ای که OneUptime منتشر کرده بر نسخه‌ای که اجرا می‌کنید اثر می‌گذارد. اگر چنین باشد، از مدیران اصلی شما خواسته می‌شود ارتقا دهند. این صفحه می‌گوید این بررسی چه چیزی می‌فرستد، چه چیزی می‌بینید و چطور آن را خاموش کنید.

:::cards
- [این بررسی چه چیزی می‌فرستد](#این-بررسی-چه-چیزی-میفرستد): Three public questions, and nothing about your installation.
- [آنچه می‌بینید](#آنچه-میبینید): پانویس، داشبورد مدیریت و یک ایمیل برای هر اطلاعیه.
- [بررسی را خاموش کنید](#بررسی-را-خاموش-کنید): برای شبکه‌ای بدون دسترسی به اینترنت، یا برای استفاده از یک آینه.
:::

## این بررسی چه چیزی می‌فرستد

The worker sends these requests to GitHub's API (`api.github.com`), without a token:

| درخواست | چه می‌پرسد |
| --- | --- |
| `GET /repos/OneUptime/oneuptime/releases/latest` | تازه‌ترین نسخهٔ OneUptime کدام است |
| `GET /repos/OneUptime/oneuptime/releases` | Only while a newer release is out, and once for each latest release: the releases newer than the one you run, and the breaking changes each one's release notes list |
| `GET /repos/OneUptime/oneuptime/security-advisories?state=published` | OneUptime کدام اطلاعیه‌های امنیتی را منتشر کرده است، هر کدام بر کدام نسخه‌ها اثر می‌گذارد و کدام نسخه آن را برطرف می‌کند |

هیچ چیز دربارهٔ نصب شما در آن‌ها نیست: نه نسخه‌ای که اجرا می‌کنید، نه نشانی آن، و نه هیچ چیز دربارهٔ کاربران، پروژه‌ها یا دادهٔ پایش شما. GitHub نشانی IP عمومی سرور شما را می‌بیند، همان‌طور که در هر درخواستی می‌بیند، و یک `User-Agent` که نام OneUptime را در خود دارد. اینکه اطلاعیه‌ای بر نسخهٔ شما اثر می‌گذارد یا نه، روی سرور خودتان تعیین می‌شود، و هیچ مرورگری GitHub را فرا نمی‌خواند.

GitHub lists the releases newest first, 100 to a page, and the check reads the list until it reaches the version you run, at most 1,000 releases. Which releases lie between yours and the latest, and what their release notes list, is worked out on your server too.

On the stable channel, `APP_TAG=stable` with Docker Compose or `updateCheck.channel: stable` with Kubernetes, the check reads the list of releases for the latest release instead, every time: the newest release whose notes say it is a stable release. See [Upgrading](/docs/installation/upgrading) for the channels.

این بررسی هنگام راه‌اندازی worker اجرا می‌شود و پس از آن روزی یک بار. حداکثر هر ۱۲ ساعت یک بار دوباره از GitHub می‌پرسد، و پس از درخواستی که ناموفق بوده، حداکثر ساعتی یک بار.

## آنچه می‌بینید

فقط به مدیران اصلی خبر داده می‌شود. تنها آن‌ها می‌توانند ارتقا دهند، و گفتن به هر کس دیگری که سرور نسخه‌ای با یک مشکل امنیتی شناخته‌شده را اجرا می‌کند، یعنی نشان دادن سروری که وصله نشده است.

- وقتی نسخهٔ تازه‌تری منتشر شود، **به‌روزرسانی در دسترس است** به پانویس Dashboard و داشبورد مدیریت افزوده می‌شود. این برچسب راهنمای ارتقا را باز می‌کند.
  - When the releases between the version you run and the newer one list breaking changes, the pill's tooltip says how many, and the edition label lists each one, newest release first, as its release notes title it. Minor releases carry breaking changes too, and each title says what to do.
  - OneUptime Health in the Admin Dashboard names the newer release and those breaking changes. It warns while there are any, while an advisory affects your version, while it cannot tell what lies in between, or once a newer release has been out for more than 30 days. Otherwise it notes the release, without a warning.
  - On the stable channel, the newer release is the newest stable release. The pill's tooltip says the installation follows the stable channel, and the edition label says so too, with or without a newer release.
- اگر یک اطلاعیهٔ امنیتی منتشرشده بر نسخه‌ای که اجرا می‌کنید اثر بگذارد، به‌جای آن **به‌روزرسانی امنیتی** با رنگ قرمز همان‌جا نشان داده می‌شود.
- سپس صفحهٔ نخست داشبورد مدیریت همهٔ اطلاعیه‌ها را فهرست می‌کند: شدت هر کدام، نسخه‌هایی که بر آن‌ها اثر می‌گذارد، نسخه‌ای که آن را برطرف می‌کند، و پیوندی به آن در GitHub. همچنین می‌گوید این بررسی آخرین بار کی اطلاعیه‌ها را خوانده است، و اگر آخرین بررسی ناموفق بوده، چرا.
- مدیران اصلی شما و ایمیل اعلان مدیریت (**تنظیمات** > **ایمیل‌ها** در داشبورد مدیریت) دربارهٔ هر اطلاعیه‌ای که بر نسخهٔ شما اثر می‌گذارد یک ایمیل دریافت می‌کنند، و هرگز ایمیل دومی دریافت نمی‌کنند.

به محض اینکه نسخه‌ای را اجرا کنید که هیچ اطلاعیه‌ای بر آن اثر نمی‌گذارد، همهٔ این‌ها از میان می‌رود. برای ارتقا، [ارتقا](/docs/installation/upgrading) را ببینید.

## بررسی را خاموش کنید

در شبکه‌ای بدون دسترسی به اینترنت، یا اگر سرور شما نباید با GitHub تماس بگیرد، این بررسی را خاموش کنید. آنگاه هیچ چیز نشان داده یا ایمیل نمی‌شود.

:::tabs
@tab Kubernetes
```yaml
updateCheck:
  disabled: true
```
@tab Docker Compose
```bash
DISABLE_UPDATE_CHECK=true
```
آن را در `config.env` تنظیم کنید، سپس `npm start` را اجرا کنید.
:::

برای اینکه به‌جای آن با یک آینه درون شبکهٔ خود بررسی کنید، بررسی را به آن آینه اشاره دهید. آینه باید با همان ساختارهای GitHub پاسخ دهد.

| مقدار Helm | تنظیم Docker Compose | پیش‌فرض |
| --- | --- | --- |
| `updateCheck.url` | `LATEST_RELEASE_CHECK_URL` | `https://api.github.com/repos/OneUptime/oneuptime/releases/latest` |
| `updateCheck.securityAdvisoriesUrl` | `SECURITY_ADVISORIES_CHECK_URL` | `https://api.github.com/repos/OneUptime/oneuptime/security-advisories` |

The check reads the list of releases at the latest release's address without its `/latest`. A mirror whose address does not end in `/releases/latest` has no list to read: nothing then names the breaking changes in between, and OneUptime Health warns of each newer release, as it cannot tell which ones are routine.

On the stable channel, the check finds the newest stable release in that list: a mirror with no list has no stable release to offer, and the Admin Dashboard says the answer is not GitHub's.

## وقتی GitHub در دسترس نیست

در شبکه‌ای بدون دسترسی به اینترنت، ناموفق بودن یک درخواست قابل انتظار است، نه یک خطا. worker آن را در سطح debug ثبت می‌کند، آنچه را آخرین بار خوانده نگه می‌دارد، و بعداً دوباره تلاش می‌کند. داشبورد مدیریت می‌گوید اطلاعیه‌ها آخرین بار کی خوانده شده‌اند، و چرا آخرین بررسی ناموفق بوده است: محدودیت نرخ GitHub، نبود مسیری به GitHub، پایان مهلت، یا پاسخی که از GitHub نیست.

## گام‌های بعدی

:::cards
- [ارتقا](/docs/installation/upgrading): به نسخهٔ تازه‌تری ارتقا دهید، هر بار یک نسخهٔ اصلی.
- [معماری](/docs/self-hosted/architecture): همهٔ اتصال‌هایی که یک OneUptime خودمیزبان برقرار می‌کند.
- [پشت VPN یا فایروال](/docs/self-hosted/behind-a-firewall): آنچه از بیرون به سرور شما می‌رسد.
:::
