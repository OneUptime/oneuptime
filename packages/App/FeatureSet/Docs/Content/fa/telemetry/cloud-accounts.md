# اتصال یک حساب ابری

یک حساب AWS، یک اشتراک Azure یا یک پروژهٔ Google Cloud را از داشبورد متصل کنید تا OneUptime همهٔ منابع آن را فهرست کند، متریک‌های کلیدی‌شان را بخواند و بگوید حال هر کدام چطور است، ثبت کند چه چیزی در آن‌ها تغییر کرده و ارائه‌دهندهٔ ابر شما دربارهٔ سلامت آن‌ها چه می‌گوید، و بخواند هزینهٔ حساب چقدر است و چطور می‌تواند کم‌تر شود. یک فرمان را در ترمینال مرورگرِ خود ابرتان اجرا می‌کنید و آنچه چاپ می‌کند را جای‌گذاری می‌کنید: نه Collectorی برای اجرا هست و نه چیزی برای نصب.

:::cards
- [Amazon Web Services](#amazon-web-services): یک نقش IAM که OneUptime با آن وارد می‌شود، یا یک کلید دسترسی.
- [Microsoft Azure](#microsoft-azure): یک برنامه با نقش‌های Monitoring Reader و Cost Management Reader.
- [Google Cloud](#google-cloud): یک حساب سرویس با شش نقش فقط‌خواندنی.
- [آنچه OneUptime می‌خواند](#آنچه-oneuptime-میخواند): منابع، متریک‌ها، تغییرها، رویدادهای سلامت و هزینه‌ها، هر چند وقت یک‌بار، و خواندنشان چه هزینه‌ای دارد.
- [هزینه‌ها و صرفه‌جویی‌های ابر](/docs/telemetry/cloud-costs): هزینهٔ هر حساب، راه‌های کم‌تر خرج کردن، و بودجه‌هایی که هشدار می‌دهند.
- [جریان‌دادن متریک‌ها و لاگ‌های CloudWatch](/docs/telemetry/cloud-streaming): هر متریک در عرض چند دقیقه، و CloudWatch Logs، از طریق Amazon Data Firehose.
- [جریان‌دادن متریک‌ها و لاگ‌های Azure Monitor](/docs/telemetry/cloud-streaming-azure): متریک‌های کلیدی در عرض چند دقیقه و لاگ‌های منابع، خوانده‌شده از هاب‌های رویداد اشتراک شما.
- [جریان‌دادن لاگ‌های Google Cloud](/docs/telemetry/cloud-streaming-google-cloud): هر لاگ همان لحظه که نوشته می‌شود، ارسال‌شده از راه Pub/Sub.
- [امنیت داده](#امنیت-داده): اتصال به امنیت داده اجازهٔ خواندن چه چیزی را می‌دهد، و هر سطح چه چیزی به فرمان می‌افزاید.
- [اقدام‌های صرفه‌جویی](#اقدامهای-صرفهجویی): دسترسی محدودی که به OneUptime اجازه می‌دهد صرفه‌جویی‌هایی را که تأیید می‌کنید اجرا کند.
- [اجازه به هوش مصنوعی برای رفع مشکلات](#اجازه-به-هوش-مصنوعی-برای-رفع-مشکلات): یک فرمان دیگر، و OneUptime AI می‌تواند آنچه را پیدا می‌کند رفع کند.
:::

## چگونه کار می‌کند

```mermaid title="از ابر شما تا منابع ابری"
flowchart TB
    cmd["یک فرمان در<br/>ترمینال ابر شما"] --> access["دسترسی فقط‌خواندنی"]
    access --> ou["OneUptime آن را<br/>هر چند دقیقه می‌خواند"]
    ou --> res["منابع ابری"]
    ou --> met["متریک‌ها"]
    ou --> chg["تغییرها و<br/>رویدادهای سلامت"]
```

- **این دسترسی فقط می‌تواند بخواند.** فرمان دسترسی‌ای می‌سازد که منابع شما و پیکربندی آن‌ها، متریک‌هایشان، آنچه تغییر کرده، رویدادهای سلامت ارائه‌دهندهٔ شما و هزینهٔ حساب را می‌خواند و هیچ کار دیگری نمی‌کند: کنش‌های فهرست‌شده در زیر در AWS، نقش‌های **Monitoring Reader** و **Cost Management Reader** در Azure، همراه با **Reservations Reader** و **Savings plan Reader** وقتی یک مدیر سراسری آن‌ها را اعطا کند، و شش نقش بیننده در Google Cloud. OneUptime هرگز با آن داده یا رازها را نمی‌خواند، جز خط‌های لاگ، وقتی اجازه دهید هوش مصنوعی لاگ‌های یک حساب را بخواند، و نمونه‌های محتوا، وقتی آن‌ها را برای [امنیت داده](#امنیت-داده) روشن کنید. برای قطع دسترسی OneUptime آن را حذف کنید.
- **OneUptime طبق زمان‌بندی می‌خواند.** برای Azure و Google Cloud هر ۵ دقیقه و برای AWS هر ۱۰ دقیقه، مگر اینکه هنگام اتصال بازهٔ دیگری انتخاب کنید. هر خواندن همچنین ثبت می‌کند که از خواندن قبلی چه چیزی تغییر کرده، و هر ۳۰ دقیقه یک خواندن همهٔ منابع را دوباره فهرست می‌کند.
- **لاگ‌ها یک گام دیگر می‌خواهند.** هیچ ابری اجازه نمی‌دهد لاگ‌هایش مانند متریک‌هایش خوانده شوند: لاگ‌ها از راه جریانی می‌آیند که شما در ابر راه‌اندازی می‌کنید و ابرتان هزینه‌اش را می‌گیرد. پس از اتصال یک حساب، OneUptime می‌گوید چه چیزی را جمع‌آوری می‌کند و **راه‌اندازی لاگ‌ها** را پیشنهاد می‌دهد، و در **ابر** > **اتصال** خط **لاگ‌ها** در هر اتصال می‌گوید آیا لاگ‌هایش می‌رسند، و تا وقتی نمی‌رسند **راه‌اندازی لاگ‌ها** کنار آن است.
- **هر منبع صفحهٔ خودش را دارد.** منابع در **ابر** > **همه منابع** همراه با سلامت، متریک‌های کلیدی، مالکان و برچسب‌هایشان نمایش داده می‌شوند. صفحهٔ یک منبع فهرست‌شده همچنین کارت **منابع مرتبط** (اینکه در چه چیزی اجرا می‌شود، چه چیزی به آن ترافیک می‌فرستد)، نقطه‌های پایانی، تگ‌ها و تنظیماتش، و برگه‌های **حوادث**، **هشدارها** و **تغییرها** را نشان می‌دهد. برای دیدن اینکه کدام منبع روی یک نشانی IP یا نام میزبان پاسخ می‌دهد، آن را، یا بخشی از آن را، در فهرست جست‌وجو کنید.
- **هر حساب صفحهٔ خودش را دارد.** حساب‌ها در **ابر** > **حساب‌ها** همراه با منابعشان بر اساس نوع و منطقه، برگهٔ **هزینه‌ها**، برگهٔ **تغییرها** و یک **توپولوژی** از چگونگی پیوند منابعشان با هم نمایش داده می‌شوند.
- **ابر با نمای کلی خود باز می‌شود.** **ابر** > **نمای کلی** منابعی را که به توجه نیاز دارند و دلیلش را، هزینهٔ حساب‌ها در این ماه را، و آنچه ابرهای شما می‌گویند می‌شود صرفه‌جویی کرد فهرست می‌کند. [هزینه‌ها و صرفه‌جویی‌های ابر](/docs/telemetry/cloud-costs) توضیح می‌دهد هزینه‌ها، صرفه‌جویی‌ها و بودجه‌ها چگونه خوانده می‌شوند. وقتی حساب‌های شما برنامه‌هایی روی بسترهای برنامهٔ مدیریت‌شده اجرا می‌کنند، کارت **بسترهای برنامه** محیط‌ها و برنامه‌های آن‌ها را می‌شمارد و هر شمارش همان فهرست را در بسترهای برنامه باز می‌کند که از پیش روی همین حساب‌ها فیلتر شده است.
- **OneUptime AI آنچه را تغییر کرده می‌خواند.** بررسی یک حادثه یا هشدارِ پیوندشده به یک منبع ابری، نخست تغییرهای آن منبع را می‌خواند و هنگام شروع، گزارش فعالیت حساب را دوباره می‌خواند.

## پیش از شروع

- **مالک پروژه، مدیر پروژه یا مدیر ابر.** فقط آن‌ها می‌توانند حساب‌های ابری را متصل، آزمایش و ویرایش کنند.
- **ترمینال ابر شما** (AWS CloudShell، Azure Cloud Shell یا Google Cloud Shell)، که کسی در آن وارد شده باشد که بتواند نقش یا کاربر IAM، ثبت برنامه یا حساب سرویس بسازد.

## Amazon Web Services

:::steps
### فرم AWS را باز کنید

به **ابر** > **اتصال** بروید و **Amazon Web Services** را انتخاب کنید.

### فرمان را در AWS CloudShell اجرا کنید

انتخاب کنید OneUptime چگونه وارد شود. **نقش IAM** روش توصیه‌شده است: هیچ چیز محرمانه‌ای ذخیره نمی‌شود و هر زمان بخواهید می‌توانید نقش را حذف کنید. فرم فرمانی را نشان می‌دهد که برای پروژهٔ شما نوشته شده است: نقشی می‌سازد که با شناسهٔ خارجی پروژهٔ شما به حساب AWS متعلق به OneUptime اعتماد می‌کند، و ARN نقش را چاپ می‌کند.

در **چه چیزی خوانده شود**، این حساب یا همهٔ حساب‌های AWS Organization خود را انتخاب کنید. فرمان سازمان را در حساب مدیریت آن اجرا کنید: یک StackSet اضافه می‌کند که همان نقش را در هر حساب قرار می‌دهد، اکنون و هنگامی که حساب‌های تازه می‌پیوندند، و به نقش حساب مدیریت اجازه می‌دهد حساب‌ها را فهرست کند. یک اتصال حداکثر ۵۰ حساب را می‌خواند.

وقتی استفاده از نقش ممکن نیست، از **کلید دسترسی** استفاده کنید: فقط حساب خودش را می‌خواند. این فرمان کاربری با همان مجوزها می‌سازد و کلید آن را چاپ می‌کند:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-access-key --user-name OneUptimeReadOnly
```

### آنچه فرمان AWS چاپ کرد را جای‌گذاری کنید

همهٔ آنچه فرمان چاپ کرد را در **آنچه فرمان چاپ کرد** جای‌گذاری کنید. OneUptime ARN نقش، یا شناسهٔ کلید دسترسی و راز آن را بیرون می‌کشد.

### AWS را آزمایش و متصل کنید

OneUptime همین که این مرحله باز می‌شود اتصال را آزمایش می‌کند: وارد می‌شود، منابعی را که پیدا می‌کند می‌شمارد و می‌گوید خواندن آن‌ها چه هزینه‌ای دارد. برای ذخیره، **اتصال** را انتخاب کنید.
:::

این نقش و این کاربر این کارها را می‌توانند بکنند، و نه هیچ کار دیگری:

| OneUptime از آن‌ها برای چه استفاده می‌کند | کنش‌ها |
| --- | --- |
| یافتن منابعی که متریک گزارش می‌دهند، و خواندن متریک‌هایشان | `cloudwatch:GetMetricData`, `cloudwatch:ListMetrics` |
| نام‌گذاری هر منبع و خواندن تگ‌هایش | `tag:GetResources`, `iam:ListAccountAliases` |
| فهرست کردن هر منبع و پیکربندی آن، از راه Cloud Control | `cloudformation:ListResources`, `ec2:DescribeInstances`, `ec2:DescribeVolumes`, `ec2:DescribeVpcs`, `ec2:DescribeSubnets`, `ec2:DescribeSecurityGroups`, `ec2:DescribeNatGateways`, `ec2:DescribeAddresses`, `ec2:DescribeNetworkInterfaces`, `autoscaling:DescribeAutoScalingGroups`, `elasticloadbalancing:Describe*`, `ecs:ListClusters`, `ecs:DescribeClusters`, `ecs:ListServices`, `ecs:DescribeServices`, `eks:ListClusters`, `eks:DescribeCluster`, `lambda:ListFunctions`, `rds:DescribeDBInstances`, `rds:DescribeDBClusters`, `elasticache:DescribeReplicationGroups`, `sqs:ListQueues`, `sqs:GetQueueAttributes`, `sns:ListTopics`, `sns:GetTopicAttributes`, `sns:ListSubscriptionsByTopic`, `dynamodb:ListTables`, `dynamodb:DescribeTable`, `kinesis:ListStreams`, `kinesis:DescribeStreamSummary`, `states:ListStateMachines`, `states:DescribeStateMachine`, `cloudfront:ListDistributions`, `elasticfilesystem:DescribeFileSystems`, `es:ListDomainNames`, `es:DescribeDomains`, `apprunner:ListServices`, `apprunner:DescribeService`, `elasticbeanstalk:DescribeEnvironments`, `wafv2:ListWebACLs`, `wafv2:GetWebACL`, `network-firewall:ListFirewalls`, `globalaccelerator:ListAccelerators`, `cognito-idp:ListUserPools`, `appsync:ListGraphqlApis`, `sagemaker:ListEndpoints`, `apigateway:GET` |
| خواندن آنچه تغییر کرده: رویدادهای مدیریتی حساب | `cloudtrail:LookupEvents` |
| خواندن رویدادهای سلامت خودِ AWS برای حساب | `health:DescribeEvent*` |
| خواندن هزینهٔ حساب، از Cost Explorer | `ce:GetCostAndUsage*`, `ce:GetSavingsPlans*`, `ce:GetReservation*`, `savingsplans:DescribeSavingsPlans` |
| خواندن راه‌های کم‌تر خرج کردن، از Cost Optimization Hub | `cost-optimization-hub:ListRecommendations`, `cost-optimization-hub:GetRecommendation` |
| خواندن وضعیت کنونی و رویدادهای اخیر یک منبع در حین بررسی | `rds:DescribeEvents`, `autoscaling:DescribeScalingActivities`, `ec2:DescribeInstanceStatus`, `ecs:DescribeTaskDefinition`, `lambda:GetFunctionConfiguration`, `lambda:GetFunctionConcurrency`, `lambda:GetAlias` |
| خواندن سهمیه‌های حساب در حین بررسی | `servicequotas:ListServiceQuotas` |
| خواندن خط‌های لاگ، فقط وقتی اجازه دهید هوش مصنوعی لاگ‌های یک حساب را بخواند | `logs:DescribeLogGroups`, `logs:FilterLogEvents` |
| فهرست کردن حساب‌های سازمان، از حساب مدیریت آن | `organizations:ListAccounts` |

`apigateway:GET` فقط روی تعریف‌های خودِ APIها مجاز است، هرگز روی کلیدهایشان، و فقط نقش حساب مدیریت می‌تواند حساب‌های سازمان را فهرست کند. خواندن‌های Cost Explorer به شکل سه خانواده از کنش‌های `Get` مجازند، برای هزینه‌ها، Savings Plans و رزروها، که چیزی را تغییر نمی‌دهند: نه نقش و نه کاربر نمی‌توانند تعهدی را بخرند، تمدید کنند یا پس بدهند. AWS Health فقط به حساب‌هایی پاسخ می‌دهد که طرح پشتیبانی Business، Enterprise On-Ramp یا Enterprise دارند: بدون آن، OneUptime یک روز بعد دوباره می‌پرسد.

OneUptime در هر منطقه نمونه‌ها و ولوم‌های EC2، VPCها، زیرشبکه‌ها و گروه‌های امنیتی، درگاه‌های NAT، گروه‌های Auto Scaling، متعادل‌کننده‌های بار (Application، Network، Gateway و Classic)، خوشه‌های EKS، خوشه‌ها و سرویس‌های ECS، تابع‌های Lambda، پایگاه‌داده‌های RDS، ElastiCache، صف‌های SQS، موضوع‌های SNS، جدول‌های DynamoDB، جریان‌های Kinesis، ماشین‌های حالت Step Functions، APIهای API Gateway، سامانه‌های فایل EFS، دامنه‌های OpenSearch، سرویس‌های App Runner، محیط‌های Elastic Beanstalk، ACLهای وب WAF، فایروال‌های Network Firewall، استخرهای کاربر Cognito، APIهای GraphQL در AppSync و نقطه‌های پایانی SageMaker را با برچسب‌هایشان فهرست می‌کند، توزیع‌های CloudFront و ACLهای وب آن‌ها را یک بار، در us-east-1، و شتاب‌دهنده‌های Global Accelerator را یک بار، در us-west-2. همچنین ثبت می‌کند که چطور به هم وصل‌اند: زیرشبکه و VPC‌ای که هر منبع در آن اجرا می‌شود و گروه‌های امنیتی‌ای که از آن محافظت می‌کنند، اینکه هر متعادل‌کننده بار ترافیک را به کجا می‌فرستد، و شبکه و نمونه‌های گرهٔ هر خوشهٔ EKS. نقشی که پیش از آنکه OneUptime نوعی را فهرست کند ساخته شده، باز هم بدون آن نوع و بدون هشدار خوانده می‌شود: فرمان را دوباره اجرا کنید تا آن نوع هم فهرست شود، مثل زیرشبکه‌ها، گروه‌های امنیتی و خوشه‌های EKS، یا ACLهای وب، فایروال‌ها، شتاب‌دهنده‌ها، استخرهای کاربر، APIهای GraphQL و نقطه‌های پایانی، که آنگاه پیش از آنکه متریکی گزارش دهند فهرست می‌شوند.

OneUptime فقط وقتی وارد یک نقش می‌شود که سیاست اعتماد آن، با شرط `sts:ExternalId` که فرمان می‌نویسد، شناسهٔ خارجی پروژهٔ شما را بخواهد. پیش از آنکه چیزی را از راه یک نقش بخواند، و پس از آن هر روز، OneUptime یک بار با شناسهٔ خارجی‌ای وارد می‌شود که هیچ پروژه‌ای ندارد: رد شدن این ورود از سوی AWS یعنی قبولی، پس CloudTrail نقش، هر چند سرور OneUptime که آن را بخوانند، تقریباً روزی یک بار یک `AccessDenied` از OneUptime نشان می‌دهد. نقشی که این ورود را بپذیرد، به هر پروژه‌ای که ARN آن را بداند اجازه می‌دهد حساب شما را از راه OneUptime بخواند، پس OneUptime آن را رد می‌کند، چیزی از راه آن نمی‌خواند و می‌گوید کدام شرط را باید افزود.

> [!NOTE]
> در یک OneUptime خودمیزبان، روش **نقش IAM** به یک هویت AWS متعلق به خودِ OneUptime نیاز دارد که بتواند `sts:AssumeRole` را فراخوانی کند: نقش IAM‌ای که سرور با آن اجرا می‌شود (روی Amazon EKS نقش پادهای آن، که در `serviceAccount.annotations` چارت Helm تنظیم می‌شود، روی Amazon ECS نقش وظیفهٔ آن، یا روی Amazon EC2 پروفایل نمونهٔ آن)، یا کلید یک کاربر IAM در `CLOUD_CONNECT_AWS_ACCESS_KEY_ID` و `CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY` که هر وقت تنظیم شده باشد به کار می‌رود. بدون هیچ‌کدام، فرم یک **کلید دسترسی** پیشنهاد می‌دهد.

## Microsoft Azure

:::steps
### فرم Azure را باز کنید

به **ابر** > **اتصال** بروید و **Microsoft Azure** را انتخاب کنید.

### فرمان را در Azure Cloud Shell اجرا کنید

این فرمان برنامه‌ای با نقش‌های **Monitoring Reader** و **Cost Management Reader** روی اشتراک فعلی شما می‌سازد، تلاش می‌کند **Reservations Reader** و **Savings plan Reader** را روی مستأجر به آن بدهد، تا رزروها و طرح‌های صرفه‌جویی‌اش را فهرست کند، که فقط یک مدیر سراسری با دسترسی ارتقایافته می‌تواند اعطا کند (برای هر کس دیگری می‌گوید که اعطا نشدند و ادامه می‌دهد)، و جزئیات برنامه را همراه با تاریخ انقضای رازش چاپ می‌کند:

```bash
SCOPE="/subscriptions/$(az account show --query id --output tsv)"
OUT=$(az ad sp create-for-rbac --name OneUptimeReadOnly --role "Monitoring Reader" --scopes "$SCOPE")
APP=$(echo "$OUT" | jq -r .appId)
az role assignment create --assignee "$APP" --role "Cost Management Reader" --scope "$SCOPE" > /dev/null
az role assignment create --assignee "$APP" --role "Reservations Reader" --scope "/providers/Microsoft.Capacity" > /dev/null 2>&1 || echo "Reservations Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
az role assignment create --assignee "$APP" --role "Savings plan Reader" --scope "/providers/Microsoft.BillingBenefits" > /dev/null 2>&1 || echo "Savings plan Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
END=$(az ad app credential list --id "$APP" --query "max([].endDateTime)" --output tsv)
echo "$OUT" | jq --arg end "$END" '. + {endDateTime: $end}'
```

در **چه چیزی خوانده شود** به‌جای آن همهٔ اشتراک‌های مستأجر را انتخاب کنید تا نقش روی گروه مدیریت ریشهٔ مستأجر قرار گیرد:

```bash
SCOPE="/providers/Microsoft.Management/managementGroups/$(az account show --query tenantId --output tsv)"
OUT=$(az ad sp create-for-rbac --name OneUptimeReadOnly --role "Monitoring Reader" --scopes "$SCOPE")
APP=$(echo "$OUT" | jq -r .appId)
az role assignment create --assignee "$APP" --role "Cost Management Reader" --scope "$SCOPE" > /dev/null
az role assignment create --assignee "$APP" --role "Reservations Reader" --scope "/providers/Microsoft.Capacity" > /dev/null 2>&1 || echo "Reservations Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
az role assignment create --assignee "$APP" --role "Savings plan Reader" --scope "/providers/Microsoft.BillingBenefits" > /dev/null 2>&1 || echo "Savings plan Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
END=$(az ad app credential list --id "$APP" --query "max([].endDateTime)" --output tsv)
echo "$OUT" | jq --arg end "$END" '. + {endDateTime: $end}'
```

### آنچه فرمان Azure چاپ کرد را جای‌گذاری کنید

همهٔ آنچه فرمان چاپ کرد را در **آنچه فرمان چاپ کرد** جای‌گذاری کنید. OneUptime مقدارهای `tenant`، `appId`، `password` و تاریخ انقضا را بیرون می‌کشد.

### Azure را آزمایش و متصل کنید

OneUptime همین که این مرحله باز می‌شود اتصال را آزمایش می‌کند. برای ذخیره، **اتصال** را انتخاب کنید.
:::

برای خواندن اشتراک‌های بیشتر با همان برنامه، هر دو نقش را در هر کدام از آن‌ها به آن بدهید:

```bash
az role assignment create --assignee <APP_ID> --role "Monitoring Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
az role assignment create --assignee <APP_ID> --role "Cost Management Reader" --scope /subscriptions/<SUBSCRIPTION_ID>
```

OneUptime هر اشتراکی را که برنامه می‌تواند بخواند، تا ۵۰ اشتراک، می‌خواند، مگر اینکه چند اشتراک را در **اشتراک‌ها** فهرست کنید. راز برنامه در تاریخ انقضایش از کار می‌افتد: از ۳۰ روز پیش از آن، هر خواندن دربارهٔ آن اخطار می‌دهد. برای دادن یک راز تازه، فرمان را دوباره اجرا کنید و آنچه چاپ می‌کند را جای‌گذاری کنید. اعتبارنامه ذخیره‌شده فقط به آدرسی فرستاده می‌شود که برای آن وارد شده است: با تغییر مستأجر یا ابر آن، دوباره خواسته می‌شود.

OneUptime در هر اشتراک منابعِ هر نوعی را که سنجه‌هایش را می‌خواند با برچسب‌ها، منطقه‌ها و گروه‌های منبعشان فهرست می‌کند، و همچنین زیرشبکه‌های هر شبکهٔ مجازی و هر گروه امنیتی شبکه را با قوانینش. همچنین ثبت می‌کند که چطور به هم وصل‌اند: زیرشبکه و شبکهٔ مجازی‌ای که هر ماشین مجازی، رابط شبکه و مجموعهٔ مقیاس در آن اجرا می‌شود و گروه‌های امنیتی شبکه‌ای که از آن محافظت می‌کنند، روی رابط‌هایش و روی زیرشبکه‌اش، اینکه هر متعادل‌کننده بار و هر Application Gateway ترافیک را به کجا می‌فرستد، و شبکه و مجموعه‌های مقیاس گرهٔ هر خوشهٔ AKS. **Monitoring Reader** همهٔ این‌ها را می‌خواند، پس چیز دیگری برای اعطا نیست.

## Google Cloud

:::steps
### فرم Google Cloud را باز کنید

به **ابر** > **اتصال** بروید و **Google Cloud** را انتخاب کنید.

### فرمان را در Google Cloud Shell اجرا کنید

آن را در پروژه‌ای که باید پایش شود اجرا کنید. APIهایی را که OneUptime می‌خواند روشن می‌کند، یک حساب سرویس با نقش‌های **Monitoring Viewer**، **Cloud Asset Viewer**، **Logs Viewer**، **Service Health Viewer**، **BigQuery Job User** و **Compute Recommender Viewer** می‌سازد، و کلید آن را چاپ می‌کند:

```bash
PROJECT_ID=$(gcloud config get-value project)
gcloud services enable monitoring.googleapis.com cloudasset.googleapis.com logging.googleapis.com cloudresourcemanager.googleapis.com servicehealth.googleapis.com bigquery.googleapis.com recommender.googleapis.com
gcloud iam service-accounts create oneuptime-read-only --display-name "OneUptime (read only)" > /dev/null 2>&1 || true
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/monitoring.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/cloudasset.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/logging.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/servicehealth.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/bigquery.jobUser --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/recommender.computeViewer --condition=None > /dev/null
gcloud iam service-accounts keys create oneuptime-key.json --iam-account "oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com"
cat oneuptime-key.json && rm oneuptime-key.json
```

در **چه چیزی خوانده شود** به‌جای آن همهٔ پروژه‌های سازمان را انتخاب کنید تا نقش‌ها روی سازمانِ پروژه قرار گیرند:

```bash
PROJECT_ID=$(gcloud config get-value project)
ORG_ID=$(gcloud projects get-ancestors "$PROJECT_ID" --format="value(id)" | tail -1)
gcloud services enable monitoring.googleapis.com cloudasset.googleapis.com logging.googleapis.com cloudresourcemanager.googleapis.com servicehealth.googleapis.com bigquery.googleapis.com recommender.googleapis.com
gcloud iam service-accounts create oneuptime-read-only --display-name "OneUptime (read only)" > /dev/null 2>&1 || true
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/monitoring.viewer --condition=None > /dev/null
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/cloudasset.viewer --condition=None > /dev/null
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/logging.viewer --condition=None > /dev/null
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/servicehealth.viewer --condition=None > /dev/null
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/bigquery.jobUser --condition=None > /dev/null
gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/recommender.computeViewer --condition=None > /dev/null
gcloud iam service-accounts keys create oneuptime-key.json --iam-account "oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com"
cat oneuptime-key.json && rm oneuptime-key.json
```

### کلید را جای‌گذاری کنید

همهٔ آنچه فرمان چاپ کرد را جای‌گذاری کنید. OneUptime پروژهٔ خودِ کلید را می‌خواند و کلید را رمزگذاری‌شده ذخیره می‌کند.

### Google Cloud را آزمایش و متصل کنید

OneUptime همین که این مرحله باز می‌شود اتصال را آزمایش می‌کند. برای ذخیره، **اتصال** را انتخاب کنید.
:::

برای خواندن پروژه‌های بیشتر با همان حساب سرویس، این نقش‌ها را در هر کدام از آن‌ها به آن بدهید و آن‌ها را در **پروژه‌ها** فهرست کنید:

```bash
for ROLE in roles/monitoring.viewer roles/cloudasset.viewer roles/logging.viewer roles/servicehealth.viewer roles/recommender.computeViewer; do gcloud projects add-iam-policy-binding <PROJECT_ID> --member "serviceAccount:oneuptime-read-only@<KEY_PROJECT_ID>.iam.gserviceaccount.com" --role "$ROLE"; done
```

اتصال یک سازمان حداکثر ۵۰ پروژهٔ آن را می‌خواند، مگر اینکه چند پروژه را در **پروژه‌ها** فهرست کنید.

OneUptime در هر پروژه نمونه‌های Compute Engine، شبکه‌های VPC، زیرشبکه‌ها و قوانین فایروال، متعادل‌کننده‌های بار با قوانین ارسال و سرویس‌های بک‌اند آن‌ها، باکت‌های Cloud Storage، خوشه‌های GKE، نمونه‌های Cloud SQL و Memorystore و Spanner، سرویس‌های Cloud Run، Cloud Functions و موضوع‌ها و اشتراک‌های Pub/Sub را با برچسب‌ها، منطقه‌ها و زون‌هایشان فهرست می‌کند. همچنین ثبت می‌کند که چطور به هم وصل‌اند: زیرشبکه و شبکه‌ای که یک نمونه در آن اجرا می‌شود و قوانین فایروالی که بر آن اعمال می‌شود، اینکه هر متعادل‌کننده بار ترافیک را به کجا می‌فرستد، و شبکه و ماشین‌های مجازی گرهٔ هر خوشهٔ GKE. پروژه‌ای که Cloud Asset API آن خاموش است باز هم وصل می‌شود، با هشداری که فرمان روشن کردنش را می‌دهد: `gcloud services enable cloudasset.googleapis.com`.

Google Cloud هیچ API برای هزینه‌های یک پروژه ندارد: OneUptime آن‌ها را از خروجی حساب صورت‌حساب شما به BigQuery می‌خواند، به محض اینکه جدولش را در **جدول خروجی صورت‌حساب** وارد کنید. [هزینه‌ها و صرفه‌جویی‌های ابر](/docs/telemetry/cloud-costs#google-cloud) نشان می‌دهد چگونه.

## امنیت داده

همین اتصال می‌تواند به [امنیت داده](/docs/data-security/index) اجازه دهد مخازن داده حساب را بخواند: باکت‌ها، پایگاه‌های داده و انبارهای داده‌اش. زیر **فیلدهای بیشتر**، **امنیت داده** تا وقتی چیز دیگری انتخاب نکنید **خاموش** است، و فرمانی که فرم نشان می‌دهد همراه با آن تغییر می‌کند:

| امنیت داده | آنچه امنیت داده می‌تواند بخواند | آنچه فرمان می‌افزاید |
| --- | --- | --- |
| **خاموش** | هیچ‌یک از مخازن حساب | هیچ |
| **فقط پیکربندی** | چه کسی به هر مخزن دسترسی دارد، و اینکه چگونه رمزگذاری، پشتیبان‌گیری و لاگ می‌شود. هرگز خود داده را نمی‌خواند. | در AWS، یک سیاست درون‌خطی دوم به نام `OneUptimeDataSecurity`، از کنش‌های خواندن. در Azure و Google Cloud، هیچ: **Monitoring Reader** و **Cloud Asset Viewer** از پیش آن را می‌خوانند. |
| **پیکربندی و نمونه‌های محتوا** | همان، به‌علاوهٔ نمونه‌هایی از اشیا و ردیف‌ها، برای یافتن داده‌های حساس در آن‌ها | در AWS، همان سیاست با `s3:ListBucket`، `s3:GetObject` و `kms:Decrypt` فقط از راه S3. در Azure، **Storage Blob Data Reader**. در Google Cloud، `roles/storage.objectViewer` و `roles/bigquery.dataViewer`. |

در AWS، فرمان نقش این سیاست را با یک خط بیشتر می‌افزاید. در سطح محتوا، آن خط این است:

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
```

IAM مجموع سیاست‌های درون‌خطی خود یک کاربر را به 2,048 نویسه محدود می‌کند، پس با **کلید دسترسی** سیاست روی یک گروه به نام `OneUptimeDataSecurity` قرار می‌گیرد که کاربر به آن می‌پیوندد:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeDataSecurity > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeDataSecurity --policy-name OneUptimeDataSecurity --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:ListAllMyBuckets","s3:GetBucketLocation","s3:GetBucketPolicyStatus","s3:GetBucketPublicAccessBlock","s3:GetAccountPublicAccessBlock","s3:GetBucketAcl","s3:GetBucketPolicy","s3:GetEncryptionConfiguration","s3:GetBucketVersioning","s3:GetBucketLogging","s3:GetBucketOwnershipControls","s3:GetReplicationConfiguration","s3:GetBucketTagging","rds:DescribeDBInstances","rds:DescribeDBClusters","rds:DescribeDBSnapshots","rds:DescribeDBSnapshotAttributes","rds:DescribeDBClusterSnapshots","rds:DescribeDBClusterSnapshotAttributes","dynamodb:ListTables","dynamodb:DescribeTable","dynamodb:DescribeContinuousBackups","redshift:DescribeClusters","redshift:DescribeLoggingStatus","es:ListDomainNames","es:DescribeDomains","elasticache:DescribeReplicationGroups","elasticfilesystem:DescribeFileSystems","kms:ListAliases","iam:GetAccountAuthorizationDetails","iam:GenerateCredentialReport","iam:GetCredentialReport"],"Resource":"*"},{"Effect":"Allow","Action":["s3:ListBucket"],"Resource":"arn:aws:s3:::*"},{"Effect":"Allow","Action":["s3:GetObject"],"Resource":"arn:aws:s3:::*/*"},{"Effect":"Allow","Action":["kms:Decrypt"],"Resource":"*","Condition":{"StringLike":{"kms:ViaService":"s3.*.amazonaws.com"}}}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeDataSecurity
aws iam create-access-key --user-name OneUptimeReadOnly
```

در Azure، سطح محتوا **Storage Blob Data Reader** را روی همان دامنه‌ای می‌افزاید که **Monitoring Reader** روی آن است:

```bash
SCOPE="/subscriptions/$(az account show --query id --output tsv)"
OUT=$(az ad sp create-for-rbac --name OneUptimeReadOnly --role "Monitoring Reader" --scopes "$SCOPE")
APP=$(echo "$OUT" | jq -r .appId)
az role assignment create --assignee "$APP" --role "Cost Management Reader" --scope "$SCOPE" > /dev/null
az role assignment create --assignee "$APP" --role "Storage Blob Data Reader" --scope "$SCOPE" > /dev/null
az role assignment create --assignee "$APP" --role "Reservations Reader" --scope "/providers/Microsoft.Capacity" > /dev/null 2>&1 || echo "Reservations Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
az role assignment create --assignee "$APP" --role "Savings plan Reader" --scope "/providers/Microsoft.BillingBenefits" > /dev/null 2>&1 || echo "Savings plan Reader was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2
END=$(az ad app credential list --id "$APP" --query "max([].endDateTime)" --output tsv)
echo "$OUT" | jq --arg end "$END" '. + {endDateTime: $end}'
```

در Google Cloud، دو نقش را می‌افزاید:

```bash
PROJECT_ID=$(gcloud config get-value project)
gcloud services enable monitoring.googleapis.com cloudasset.googleapis.com logging.googleapis.com cloudresourcemanager.googleapis.com servicehealth.googleapis.com bigquery.googleapis.com recommender.googleapis.com
gcloud iam service-accounts create oneuptime-read-only --display-name "OneUptime (read only)" > /dev/null 2>&1 || true
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/monitoring.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/cloudasset.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/logging.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/servicehealth.viewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/bigquery.jobUser --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/recommender.computeViewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/storage.objectViewer --condition=None > /dev/null
gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com" --role roles/bigquery.dataViewer --condition=None > /dev/null
gcloud iam service-accounts keys create oneuptime-key.json --iam-account "oneuptime-read-only@$PROJECT_ID.iam.gserviceaccount.com"
cat oneuptime-key.json && rm oneuptime-key.json
```

فرمان یک سطح پایین‌تر، سیاست AWS را با سیاست آن سطح جایگزین می‌کند. **خاموش** چیزی نمی‌افزاید، پس آنچه را فرمانی پیشین اعطا کرده سر جایش می‌گذارد تا وقتی خودتان آن را حذف کنید: سیاست `OneUptimeDataSecurity` در AWS، با `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeDataSecurity`، و نقش‌های سطح محتوا در Azure و Google Cloud. در هر دو حالت، امنیت داده بی‌درنگ از خواندن دست می‌کشد: فقط آنچه را سطح اتصال می‌گوید می‌خواند. [راه‌اندازی امنیت داده](/docs/data-security/setup) همهٔ کنش‌های این سیاست را فهرست می‌کند، و اینکه امنیت داده از آنچه می‌خواند چه چیزی را نگه می‌دارد.

## بررسی‌های پرونده امنیتی

در AWS، همین اتصال می‌تواند به یک [پرونده امنیتی](/docs/telemetry/security-cases#oneuptime-چگونه-یک-گام-را-بررسی-میکند) اجازه دهد بررسی کند که آنچه حمله در یک کاربر یا نقش IAM تغییر داد برگردانده شده است: کلید دسترسی‌ای که ساخت، رمز عبور کنسولی که تعیین کرد، سیاست‌هایی که پیوست کرد یا نوشت، گروه‌هایی که کاربر را به آن‌ها افزود، دستگاه MFA که فعال کرد، کاربر یا نقشی که ساخت، و سیاست اعتمادی که روی یک نقش گذاشت. زیر **فیلدهای بیشتر**، **بررسی‌های پرونده امنیتی** تا وقتی روشنش نکنید **خاموش** است، و فرمانی که فرم نشان می‌دهد همراه با آن تغییر می‌کند. هر کنش فقط می‌خواند و هیچ‌کدام رازی را نمی‌خواند: شناسهٔ کلید دسترسی و اینکه فعال است یا نه، نه خود کلید، و اینکه رمز عبور کنسول تعیین شده است، نه خود رمز عبور. سند یک سیاست درون‌خطی، که می‌گوید سیاست چه چیزی را اعطا می‌کند، فقط برای سیاستی خوانده می‌شود که حمله نوشت، تا سند آن از سندی که کسی سر جایش برگردانده تشخیص داده شود. سندی که حمله نوشته و از ۱٬۰۰۰ نویسه‌ای که OneUptime از یک رویداد CloudTrail نگه می‌دارد بلندتر است، دوباره و به‌طور کامل از تاریخچهٔ رویدادهای CloudTrail حساب خوانده می‌شود، با `cloudtrail:LookupEvents` که هر اتصال برای خواندن آنچه تغییر کرده دارد.

| آنچه پرونده از هر کاربر و نقشی که رویدادهای CloudTrail آن نام می‌برند می‌خواند | کنش‌ها |
| --- | --- |
| کاربر، یا اینکه دیگر نیست | `iam:GetUser` |
| کلیدهای دسترسی آن، و اینکه هر کدام فعال است یا نه | `iam:ListAccessKeys` |
| اینکه رمز عبور کنسول دارد یا نه، و از چه زمانی | `iam:GetLoginProfile` |
| سیاست‌های مدیریت‌شدهٔ آن، نام سیاست‌های درون‌خطی آن، و سند سیاستی که حمله نوشت | `iam:ListAttachedUserPolicies`, `iam:ListUserPolicies`, `iam:GetUserPolicy` |
| گروه‌هایی که در آن‌هاست | `iam:ListGroupsForUser` |
| دستگاه‌های MFA آن | `iam:ListMFADevices` |
| نقش، اینکه سیاست اعتماد آن به چه کسی اعتماد دارد، یا اینکه دیگر نیست | `iam:GetRole` |
| سیاست‌های مدیریت‌شدهٔ نقش، نام سیاست‌های درون‌خطی آن، و سند سیاستی که حمله نوشت | `iam:ListAttachedRolePolicies`, `iam:ListRolePolicies`, `iam:GetRolePolicy` |

فرمان نقش با یک خط بیشتر سیاست درون‌خطی جداگانه‌ای، `OneUptimeSecurityCaseChecks`، را می‌افزاید، و StackSet یک سازمان آن را در نقش هر حساب قرار می‌دهد:

```bash
aws iam put-role-policy --role-name "$ROLE" --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
```

با **کلید دسترسی** سیاست روی گروهی با همان نام، `OneUptimeSecurityCaseChecks`، قرار می‌گیرد که کاربر به آن می‌پیوندد:

```bash
aws iam create-user --user-name OneUptimeReadOnly > /dev/null 2>&1 || true
aws iam put-user-policy --user-name OneUptimeReadOnly --policy-name OneUptimeReadOnly --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["cloudwatch:GetMetricData","cloudwatch:ListMetrics","tag:GetResources","iam:ListAccountAliases","cloudformation:ListResources","ec2:DescribeInstances","ec2:DescribeVolumes","ec2:DescribeVpcs","ec2:DescribeSubnets","ec2:DescribeSecurityGroups","ec2:DescribeNatGateways","ec2:DescribeAddresses","ec2:DescribeNetworkInterfaces","autoscaling:DescribeAutoScalingGroups","elasticloadbalancing:Describe*","ecs:ListClusters","ecs:DescribeClusters","ecs:ListServices","ecs:DescribeServices","eks:ListClusters","eks:DescribeCluster","lambda:ListFunctions","rds:DescribeDBInstances","rds:DescribeDBClusters","elasticache:DescribeReplicationGroups","sqs:ListQueues","sqs:GetQueueAttributes","sns:ListTopics","sns:GetTopicAttributes","sns:ListSubscriptionsByTopic","dynamodb:ListTables","dynamodb:DescribeTable","kinesis:ListStreams","kinesis:DescribeStreamSummary","states:ListStateMachines","states:DescribeStateMachine","cloudfront:ListDistributions","elasticfilesystem:DescribeFileSystems","es:ListDomainNames","es:DescribeDomains","apprunner:ListServices","apprunner:DescribeService","elasticbeanstalk:DescribeEnvironments","wafv2:ListWebACLs","wafv2:GetWebACL","network-firewall:ListFirewalls","globalaccelerator:ListAccelerators","cognito-idp:ListUserPools","appsync:ListGraphqlApis","sagemaker:ListEndpoints","cloudtrail:LookupEvents","health:DescribeEvent*","ce:GetCostAndUsage*","ce:GetSavingsPlans*","ce:GetReservation*","savingsplans:DescribeSavingsPlans","cost-optimization-hub:ListRecommendations","cost-optimization-hub:GetRecommendation","rds:DescribeEvents","autoscaling:DescribeScalingActivities","ec2:DescribeInstanceStatus","ecs:DescribeTaskDefinition","lambda:GetFunctionConfiguration","lambda:GetFunctionConcurrency","lambda:GetAlias","servicequotas:ListServiceQuotas","logs:DescribeLogGroups","logs:FilterLogEvents"],"Resource":"*"},{"Effect":"Allow","Action":["apigateway:GET"],"Resource":["arn:aws:apigateway:*::/restapis*","arn:aws:apigateway:*::/apis*"]}]}'
aws iam create-group --group-name OneUptimeSecurityCaseChecks > /dev/null 2>&1 || true
aws iam put-group-policy --group-name OneUptimeSecurityCaseChecks --policy-name OneUptimeSecurityCaseChecks --policy-document '{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["iam:GetUser","iam:ListAccessKeys","iam:GetLoginProfile","iam:ListAttachedUserPolicies","iam:ListUserPolicies","iam:GetUserPolicy","iam:ListGroupsForUser","iam:ListMFADevices","iam:GetRole","iam:ListAttachedRolePolicies","iam:ListRolePolicies","iam:GetRolePolicy"],"Resource":"*"}]}'
aws iam add-user-to-group --user-name OneUptimeReadOnly --group-name OneUptimeSecurityCaseChecks
aws iam create-access-key --user-name OneUptimeReadOnly
```

پرونده یک تغییر را فقط از راه اتصالی می‌خواند که به حسابی که تغییر در آن انجام شده دسترسی دارد، و از راه اتصالی که **بررسی‌های پرونده امنیتی** آن **خاموش** است چیزی از IAM نمی‌پرسد: آن تغییرها را نام می‌برد تا شما تأییدشان کنید، و می‌گوید آن را روشن کنید. **خاموش** چیزی نمی‌افزاید، پس آنچه را فرمانی پیشین اعطا کرده سر جایش می‌گذارد تا وقتی خودتان آن را با `aws iam delete-role-policy --role-name <your role> --policy-name OneUptimeSecurityCaseChecks` حذف کنید. فرمانی که پیش از آنکه این تنظیم نقش‌ها را بخواند اجرا شده، فقط خواندن یک کاربر را اعطا می‌کند، و فرمانی که پیش از آنکه سند سیاست‌های درون‌خطی را بخواند اجرا شده، خواندن هیچ سندی را اعطا نمی‌کند: فرمان اتصال را دوباره اجرا کنید، و تا آن موقع، پرونده آن تغییرها را نام می‌برد تا شما تأییدشان کنید و می‌گوید آن را اجرا کنید.

## آنچه OneUptime می‌خواند

| | AWS | Azure | Google Cloud |
| --- | --- | --- | --- |
| منابع | هر منبع از نوع‌هایی که OneUptime می‌شناسد، در هر منطقه‌ای که استفاده می‌کنید، از Cloud Control | هر منبع در اشتراک‌ها، از Resource Graph | هر منبع در پروژه‌ها، از Cloud Asset Inventory |
| متریک‌ها | متریک‌های کلیدی هر سرویس، مانند CPU، شبکه و بررسی‌های وضعیت یک نمونه | تا ۲۰ متریک کلیدی برای هر منبع | متریک‌های کلیدی هر نوع منبع |
| تغییرها | رویدادهای مدیریتی CloudTrail | رویدادهای اداری گزارش فعالیت | گزارش ممیزی Admin Activity |
| رویدادهای سلامت | AWS Health | Service Health و Resource Health | Service Health |
| هزینه‌ها | هزینهٔ هر روز، صورت‌حساب‌شده، مستهلک‌شده و خالص، بر اساس سرویس و منطقه، و با روشن‌بودن «هزینه به تفکیک منبع» بر اساس منبع، از Cost Explorer | هزینهٔ هر روز، واقعی و مستهلک‌شده، بر اساس منبع و سرویس، از Cost Management | هزینهٔ هر روز، با اعتبارها و بدون آن‌ها، بر اساس سرویس، منطقه و منبع، از خروجی صورت‌حساب شما به BigQuery |
| راه‌های کم‌تر خرج کردن | Cost Optimization Hub | Azure Advisor | Recommender |
| تعهدها | Savings Plans و Reserved Instances: چه چیزی را پوشش می‌دهند و چه بخشی از آن‌ها استفاده می‌شود، از Cost Explorer، و هر کدام با پایانش، از Cost Explorer و API مربوط به Savings Plans | طرح‌های صرفه‌جویی و رزروها: چه چیزی را پوشش می‌دهند، از Cost Management، و هر کدام با پایانش، با Reservations Reader و Savings plan Reader | تخفیف‌های استفادهٔ تعهدشده: چه چیزی را پوشش می‌دهند، از خروجی صورت‌حساب شما به BigQuery، و هر تعهد Compute Engine با پایانش، از Cloud Asset Inventory |
| خواندن هر | ۱۰ دقیقه | ۵ دقیقه | ۵ دقیقه |
| منبع حذف‌شده | وقتی یک فهرست کامل دیگر آن را ندارد بایگانی می‌شود | وقتی یک فهرست کامل دیگر آن را ندارد بایگانی می‌شود | وقتی یک فهرست کامل دیگر آن را ندارد بایگانی می‌شود |

هر خواندن از جایی ادامه می‌یابد که خواندن قبلی متوقف شد، پس هر نقطهٔ داده و هر تغییر فقط یک‌بار نوشته می‌شود. وقتی **لاگ‌های ممیزی ابر** در رویدادهای امنیتی روشن باشد، همین خواندن‌ها لاگ‌های ممیزی حساب‌ها را هم به‌صورت [رویدادهای امنیتی](/docs/telemetry/security-events#خواندن-لاگهای-ممیزی-حسابهای-ابری-شما) نگه می‌دارند. نخستین خواندن یک اتصال تازه ظرف یک دقیقه آغاز می‌شود و برای متریک‌ها یک ساعت و برای تغییرها ۲ ساعت به عقب برمی‌گردد؛ پس از یک وقفه، یک خواندن برای بیشتر متریک‌ها حداکثر ۶ ساعت و برای تغییرها حداکثر ۲۴ ساعت به عقب برمی‌گردد. منبعی که فقط متریک گزارش می‌دهد و هیچ فهرستی آن را ندارد، پس از ۷ روز بدون متریک بایگانی می‌شود. وقتی OneUptime نتواند حسابی را بخواند، چون رازش منقضی شده یا نقشی از آن گرفته شده است، منابعش با وضعیت **بدون گزارش‌دهی** می‌مانند: فقط روزهایی شمرده می‌شوند که حساب در آن‌ها خوانده می‌شود. وقتی اتصالی را حذف یا خاموش کنید، منابعش ۷ روز بعد بایگانی می‌شوند. هزینه‌ها روزی دو بار خوانده می‌شوند و راه‌های کم‌تر خرج کردن و تعهدها روزی یک بار.

فراخوانی‌های OneUptime با قیمت‌های ابر شما به حساب ابری‌تان صورت‌حساب می‌شود. فهرست کردن منابع، خواندن تغییرها و رویدادهای سلامت، خواندن راه‌های کم‌تر خرج کردن و خواندن هزینه‌های Azure رایگان است؛ خواندن متریک‌ها هزینه دارد، و خواندن هزینه‌های AWS و Google Cloud هم. آزمایش هزینهٔ آنچه را پیدا می‌کند برآورد می‌کند، و خواندنِ کم‌تر هزینهٔ کم‌تری دارد: **فاصلهٔ خواندن متریک‌ها** را در **فیلدهای بیشتر** تغییر دهید.

| ابر | قیمت |
| --- | --- |
| AWS | CloudWatch `GetMetricData`: $۰٫۰۱ برای هر ۱٬۰۰۰ متریک، و هر متریک کلیدی یک منبع در هر خواندن یک متریک است |
| هزینه‌های AWS | Cost Explorer: $۰٫۰۱ برای هر درخواست. هر خواندن هزینه‌ها دو یا چند درخواست بیشتر می‌فرستد، تعهدها ده تا شانزده درخواست در روز و «هزینه به تفکیک منبع» چند درخواست بیشتر در روز |
| Azure | نخستین ۱٬۰۰۰٬۰۰۰ خواندن متریک در ماه برای هر اشتراک رایگان است، سپس $۰٫۰۱ برای هر ۱٬۰۰۰ |
| Google Cloud | نخستین ۱٬۰۰۰٬۰۰۰ سری زمانی خوانده‌شده در ماه رایگان است، سپس $۰٫۵۰ برای هر میلیون |
| هزینه‌های Google Cloud | BigQuery برای پرس‌وجوی خروجی صورت‌حساب شما هزینه می‌گیرد: نخستین ۱ TiB در ماه رایگان است، سپس $۶٫۲۵ برای هر TiB |

متریک‌های کلیدی یک فضای نام Service Bus یا Event Hubs برای هر یک از صف‌ها، تاپیک‌ها و Event Hubهای آن خوانده می‌شوند، جدا شده بر پایه بُعد `EntityName`، در همان یک فراخوانی برای هر فضای نام در هر خواندن: با خواندن هر ۵ دقیقه، فضای نامی با ۵۰ صف ساعتی ۱۲ فراخوانی هزینه دارد، همان اندازه که فضای نامی با یک صف. هر خواندن تا ۱٬۰۰۰ تا از آن‌ها را برای هر فضای نام برمی‌دارد، و وقتی بیشتر باشند این را می‌گوید. متریک‌های هر کدام در صفحهٔ خودش زیر [صف‌ها](/docs/telemetry/queues#azure-service-bus) نشان داده می‌شود، به همان شکلی که گیرنده `azure_monitor` کالکتور آن‌ها را جا می‌دهد، و هر جا آن گیرنده هم یک متریکِ یک صف را بخواند، مقادیر آن نگه داشته می‌شود و مقادیر اتصال کنار می‌رود، پس هیچ چیز دو بار شمرده نمی‌شود.

`Requests` یک Container App برای هر دستهٔ کد وضعیت یک بار خوانده می‌شود تا صفحه‌اش پاسخ‌های 5xx را جدا کند، در یک فراخوانی جداگانه که Container Appsهای یک اشتراک و منطقه در آن شریک‌اند: با خواندن هر ۵ دقیقه، تا ۵۰ Container App ساعتی ۱۲ فراخوانی بیشتر هزینه دارند، همان اندازه که یکی.

متریک‌های Azure Monitor همان‌طور خوانده می‌شوند که Microsoft برای خواندن منابع بسیار توصیه می‌کند. منابعِ یک اشتراک، منطقه و نوع که با متریک‌های یکسان خوانده می‌شوند، فراخوانی‌های `metrics:getBatch` تا ۵۰ تایی را با هم به کار می‌برند، هر فراخوانی فقط تجمیع‌هایی را می‌خواهد که همه متریک‌هایش با آن‌ها ارائه می‌شوند، و در هر منطقه از یک اشتراک حداکثر ۴ فراخوانی هم‌زمان اجرا می‌شوند، و تا وقتی Azure بگوید مشغول است، کمتر. فراخوانی‌ای که Azure محدودش کند پس از مدتی انتظار، یا به اندازه‌ای که Azure بخواهد، دوباره فرستاده می‌شود، و متریکی که Azure برایش بیش از حد مشغول بود، در همان خواندن و در خواندن بعدی دوباره خواسته می‌شود. متریکی که Azure بگوید برای یک منبع ارائه نمی‌کند، تا یک روز دوباره خواسته نمی‌شود. منبعی که Azure Monitor نتواند آن را شناسایی کند نیز تا یک روز دوباره خواسته نمی‌شود، و خواندن همه چنین منابعی را در یک هشدار نام می‌برد، در حالی که منابع دیگرِ همان فراخوانی همچنان خوانده می‌شوند، و اگر Azure آن فراخوانی را رد کرده باشد، یکی‌یکی. Azure Monitor هیچ متریکی از رابط شبکه خودِ یک نقطه پایانی خصوصی نگه نمی‌دارد، پس متریک‌ها هرگز برای آن خواسته نمی‌شوند. خواندن دسته‌ای به نقش **Monitoring Reader** روی خود اشتراک نیاز دارد که فرمان راه‌اندازی آن را می‌دهد: جایی که برنامه آن را فقط روی برخی منابع دارد، آن منابع یکی‌یکی خوانده می‌شوند و خواندن این را می‌گوید. بالای متریک‌های یک منبع، صفحه‌اش می‌گوید آخرین بار کی خوانده شده‌اند، و **نمایش علت** آن‌هایی را که خوانده نشدند، همراه با پاسخ Azure، فهرست می‌کند.

چند متریک کلیدی که Azure Monitor در ریزترین حالت هم آن‌ها را پنج‌دقیقه‌ای نگه می‌دارد، مانند بررسی سلامت یک برنامهٔ App Service و فضای ذخیرهٔ یک حساب Azure Cosmos DB، هر ۱۵ دقیقه در یک فراخوانی جداگانه خوانده می‌شوند، هر فراخوانی ۳ نقطه: با خواندن هر ۵ دقیقه، چنین منبعی ساعتی ۴ فراخوانی بیشتر هزینه دارد، و منبعی بدون آن‌ها هیچ هزینهٔ بیشتری ندارد. ردیف هر کدام در صفحهٔ منبعش می‌گوید که هر ۵ دقیقه می‌آید؛ به مانیتور هر کدام از آن‌ها پنجره‌ای ۳۰ دقیقه‌ای یا بیشتر بدهید. میان فراخوانی‌هایشان، منبع آخرین مقدارهایشان را تا وقتی ۴۰ دقیقه از آن‌ها بگذرد نگه می‌دارد تا در صفحه و سلامت منبع نیایند و نروند، و کاشی هر کدام می‌گوید مقدارش چقدر قدیمی است. برنامهٔ App Service دارای بررسی سلامت با همان بررسی سنجیده می‌شود: به‌محض اینکه یک نمونه در آن ناموفق شود **کاهش کارایی**، و وقتی کمتر از نیمی از نمونه‌هایش آن را بگذرانند **ناسالم**. صفحهٔ یک حساب Azure Cosmos DB با اندازهٔ داده، اندازهٔ ایندکس و سندهایش آغاز می‌شود. Azure Monitor چند متریک کلیدی را یک‌ساعته نگه می‌دارد، مانند ظرفیت استفاده‌شدهٔ یک حساب Azure Storage: این‌ها ساعتی یک بار خوانده می‌شوند، وقتی ۲ ساعت از آن‌ها گذشته است، و تا ۴ ساعت نگه داشته می‌شوند. مصرف سیستم فایل یک برنامهٔ App Service، که Azure Monitor آن را در دوره‌های شش‌ساعته نگه می‌دارد، هر ۶ ساعت می‌رسد، ۱۲ تا ۱۸ ساعت پس از دوره‌ای که می‌سنجد، و تا ۱۹ ساعت نگه داشته می‌شود.

مصرف حافظه و دیسک یک VM در Compute Engine جزو متریک‌های خود Google Cloud نیست: [Ops Agent](https://docs.cloud.google.com/stackdriver/docs/solutions/agents/ops-agent/installation) آن‌ها را از درون VM گزارش می‌دهد. OneUptime آن‌ها را از هر VM که این عامل را اجرا می‌کند می‌خواند و می‌سنجد حافظه و پرترین دیسکش چقدر پر است؛ صفحهٔ یک VM بدون آن می‌گوید که به این عامل نیاز دارد و به راهنمای نصب Google پیوند می‌دهد. از پروژه‌ای که هیچ VM آن این عامل را اجرا نمی‌کند، ساعتی یک بار پرسیده می‌شود، نه در هر خواندن. به هر VM که آن‌ها را گزارش می‌دهد، سه مانیتور پیشنهادی دیگر عرضه می‌شود، هر کدام در بازهٔ ۱۵ دقیقه: حافظه‌اش در ۹۵٪ یا بیشتر، و هر یک از دیسک‌هایش در ۹۰٪ یا بیشتر و در ۹۵٪ یا بیشتر. حادثهٔ هر کدام فرمان `gcloud compute ssh` را می‌دهد که نشان می‌دهد چه چیزی VM را پر کرده است، برای اجرا در Google Cloud Shell. به VM بدون این عامل هیچ‌کدام از این سه عرضه نمی‌شود.

زبانهٔ **متریک‌ها**ی یک منبع، وقتی **فهرست‌کردن متریک‌ها** را انتخاب کنید، متریک‌های دیگری را که ابرِ آن برایش منتشر می‌کند زیر **متریک‌های بیشتر** فهرست می‌کند، و فهرست‌کردن هزینه‌ای ندارد. با **افزودن**، یکی از آن‌ها از خواندن بعدی همراه با متریک‌های کلیدی منبع خوانده می‌شود، برای همان منبع یا برای هر منبعِ هم‌نوع آن که اتصال می‌خواند، تا بتوانید مانند یک متریک کلیدی نمودارش را رسم کنید و برایش هشدار بگذارید؛ کادر گفتگو از پیش می‌گوید این کار چقدر به صورت‌حساب اضافه می‌کند. متریکی را که بُعد دارد می‌توان به تفکیک یکی از بُعدهایش هم افزود، مانند `ApiName` در Azure یا `AvailabilityZone` در یک متعادل‌کننده بار AWS، به صورت یک سری برای هر مقدار، تا ۱۰ سری برای هر منبع. در Google Cloud که برای هر سری زمانی‌ای که یک خواندن برمی‌گرداند هزینه می‌گیرد، OneUptime فقط ۱۰ مقدار پرکار هر منبع را می‌خواهد و هر ساعت بررسی می‌کند که کدام‌اند. یک VM که از وقتی Ops Agent روی آن اجرا شود چنین متریکی را گزارش کند، از خواندن بعدی خوانده می‌شود. برای متریکی که Google Cloud نمی‌تواند مقدارهایش را رتبه‌بندی کند، پرکارترین‌ها هر ساعت از میان همهٔ مقدارها یافته می‌شوند که Google Cloud برای همه‌شان هزینه می‌گیرد: پنجرهٔ گفت‌وگو این را پیش از افزودن می‌گوید و آن‌ها را در هزینه حساب می‌کند. **حذف** پیش از هر چیز مانیتورها، ویجت‌های داشبورد، SLOها و قواعد ضبطی را که آن متریک را می‌خوانند، هر کدام با یک پیوند، نام می‌برد، چون پس از حذف متریک دیگر دادهٔ تازه نمی‌گیرند. برای متریکی که برای همهٔ منابع هم‌نوعش افزوده شده است، **حذف** می‌تواند به جای آن، متریک را فقط برای منابعی که آن‌ها می‌خوانند نگه دارد تا بقیه دیگر هزینه‌ای نداشته باشند. برای هر منبع حداکثر ۱۰ متریک افزوده‌شده خوانده می‌شود و برای هر اتصال ۵۰، و مالکان پروژه و مدیران پروژه می‌توانند آن‌ها را اضافه و حذف کنند. هر بخش از متریک‌های یک منبع همچنین متریک‌های کلیدی‌ای را که منبع در بازهٔ زمانیِ نمایش‌داده‌شده گزارش نداده است می‌شمارد: آن شمارش را باز کنید تا ببینید از چه زمانی گزارش نشده‌اند و دلیل احتمالی آن چیست، مانند متریکی که فقط رپلیکا آن را گزارش می‌دهد یا خواندنی که ابر رد کرده است، همراه با راه رفع آن.

دو متریک کلیدی که ابرهایشان منسوخ می‌کنند دیگر خوانده نمی‌شوند: `ServerSideLatency` یک حساب Azure Cosmos DB که `ServerSideLatencyDirect` و `ServerSideLatencyGateway` جایش را می‌گیرند، و `pubsub.googleapis.com/topic/send_message_operation_count` یک موضوع Pub/Sub که `pubsub.googleapis.com/topic/message_sizes_count` جایش را می‌گیرد. مانیتوری از نوع Metrics که یکی از آن‌ها را می‌خواند، اکنون جایگزینش را می‌خواند، و **فعالیت اخیر** در **نمای کلی** آن می‌گوید چه تغییر کرده است: مانیتور Cosmos DB تأخیری را که حسابش گزارش می‌دهد، مستقیم یا از راه gateway، با همان آستانه‌ها می‌خواند، و مانیتور Pub/Sub به‌جای عملیات انتشار در ثانیه، پیام‌های منتشرشده در دقیقه را می‌خواند، پس هر آستانه‌ای که با آن مقایسه می‌شود ۶۰ برابر مقدار قبلی است. معیارهای مانیتور جابه‌جاشده را بازبینی کنید. نمودارهای یک داشبورد و متریک یک SLO هم به همین شکل جابه‌جا می‌شوند. مانیتوری که جابه‌جا نشد، مانند مانیتور Pub/Sub که انتشارها را بر اساس کد پاسخ می‌خواند، متریکش همچنان برایش خوانده می‌شود و **نمای کلی** آن می‌گوید به‌جای آن چه بخواند؛ مانیتور حساب Cosmos DB که هیچ‌یک از دو تأخیر را گزارش نکرده بود، ظرف یک ساعت پس از اینکه حساب یکی را گزارش دهد جابه‌جا می‌شود.

## آنچه در OneUptime می‌بینید

- **صفحهٔ یک حساب.** در **ابر** > **حساب‌ها**، نمای کلی یک حساب منابع آن را بر اساس نوع و منطقه می‌شمارد و می‌گوید یک اتصال آخرین بار کی آن را خوانده است. برگهٔ **منابع** آن‌ها را فهرست می‌کند، برگهٔ **تغییرها** آنچه در آن تغییر کرده را از تازه‌ترین فهرست می‌کند، و **توپولوژی** منطقه‌هایش، شبکه‌های درون آن‌ها و آنچه در هر کدام اجرا می‌شود را می‌کشد، همراه با حوادث و هشدارهای باز روی منابعی که به آن‌ها پیوند خورده‌اند. در **تغییرها**، کنار تغییری که OneUptime AI داده است **OneUptime AI** نوشته می‌شود، همراه با حادثه یا هشداری که رفع کرد (مگر اینکه خصوصی باشد)، اینکه چه کسی آن را تأیید کرد یا خودش اجرا شد، و پیوندی به مدخل آن در **فعالیت هوش مصنوعی** حساب. **فید** آن ثبت می‌کند که حساب چگونه به OneUptime آمد، عامل هوش مصنوعی ابری آن کی وصل یا بازنشانی شد، و چه کسی آنچه OneUptime AI مجاز است در آن انجام دهد را تغییر داد. نمای **اتصال‌ها** نشان می‌دهد هر منبع به چه چیزی متصل است، در اطراف آن: ابتدا پرارتباط‌ترین منابع حساب، سپس منبعی که انتخاب می‌کنید، جستجوی شما یا آنچه نیاز به توجه دارد، و یک کلیک منبعی را به وسط می‌برد. **باز کردن در توپولوژی** روی کارت **منابع مرتبط** یک منبع آن را همان‌جا باز می‌کند.
- **تغییرهای یک منبع.** یک تغییر به‌صورت یک رویداد تغییر نگه داشته می‌شود که به منبعی که تغییر داد و به حساب آن پیوند خورده، و به‌صورت یک نشانگر روی نمودارهای متریک منبع همراه با حوادث و هشدارهایش کشیده می‌شود. نمودارهایی که به هیچ منبعی فیلتر نشده‌اند گزارش فعالیت حساب ابری را کنار می‌گذارند، تا یک حساب شلوغ استقرارهای شما را کنار نزند؛ رویدادهای سلامت ارائه‌دهنده روی آن‌ها می‌مانند.
- **حوادث و هشدارها.** یک منبع ابری را در منابع پیوندشدهٔ یک مانیتور، یک حادثه یا یک هشدار پیوند دهید تا حوادث و هشدارهای آن در صفحهٔ منبع فهرست شوند. یک مانیتور وب‌سایت، API، SSL، ping یا پورت که میزبانش، مستقیم یا از راه DNS، به نقطهٔ پایانی یک منبع می‌رسد، آن منبع را زیر **منابع ابری پیشنهادی** روی کارت **منابع پیوندشده** خود فهرست می‌کند: برای پیوند دادنش **پیوند منبع** را انتخاب کنید.
- **سلامت یک منبع.** هر خواندن تازه‌ترین مقدار متریک‌های کلیدی یک منبع را نگه می‌دارد و آن‌ها را ارزیابی می‌کند: یک منبع **سالم**، **کاهش کارایی** یا **ناسالم** را همراه با دلیل نشان می‌دهد، مثلاً بررسی‌های وضعیتِ ناموفق یا فضای ذخیره‌سازیِ تقریباً پر، و وقتی متریک‌هایش متوقف شوند **بدون گزارش‌دهی** را. **ابر** > **نمای کلی** و نمای کلی یک حساب آنچه را به توجه نیاز دارد فهرست می‌کنند، فوری‌ترین را اول. صفحهٔ یک منبع با عددهایی آغاز می‌شود که نوع آن با آن‌ها خوانده می‌شود، مانند CPU، حافظه، شبکه و دیسک‌های یک ماشین مجازی، و عددی که آخرین خواندن نیاورده **گزارش نشده** نشان می‌دهد. یک خواندن، سلامت یک منبع را به‌محض تغییرش ذخیره می‌کند، و عددهای صفحهٔ آن را وقتی یکی از آن‌ها نصف یا دو برابر شود، یا وقتی ۲۰ دقیقه از آن‌ها گذشته باشد.
- **مانیتورهای پیشنهادی.** **توصیه‌ها**ی یک حساب مانیتورهایی را که OneUptime برای منابع آن توصیه می‌کند، بر اساس نوع منبع فهرست می‌کند، همراه با منابعی که هر کدام برای آن‌هاست و تعداد منابعی که آن را دارند: یکی را به یک منبع یا یک‌جا به همه منابع هم‌نوع آن اضافه کنید، و منوی کناری مواردی را که هنوز باید تنظیم شوند می‌شمارد. زبانهٔ **توصیه‌ها**ی یک منبع، مانیتورهای خود آن را پیشنهاد می‌دهد. هر مانیتور متریک‌های کلیدی‌ای را که اتصال می‌خواند هر ۵ دقیقه می‌خواند، در AWS برای ۳۰ دقیقهٔ اخیر و در Azure و Google Cloud برای ۱۵ دقیقهٔ اخیر، و به منبع خود پیوند می‌خورد. اتصالی که کمتر خوانده می‌شود به هر مانیتور بازهٔ طولانی‌تری می‌دهد، آن‌قدر که هر مقداری را که یک خواندن می‌آورد بسنجد: با خواندن هر ساعت، ۲ ساعت اخیر. مانیتوری که پیش از تغییر فاصلهٔ خواندن ساخته شده، بازهٔ خود را نگه می‌دارد. شمارشی مانند خطاها یا درخواست‌های محدودشده در کل آن بازه جمع زده می‌شود، پس حسابی که [متریک‌هایش را به‌صورت جریانی می‌فرستد](/docs/telemetry/cloud-streaming) و حسابی که خوانده می‌شود یکسان هشدار می‌دهند، و حساب جریانی زودتر. روزهای باقی‌ماندهٔ یک گواهی، که ACM روزی دو بار منتشر می‌کند، هر ساعت یک بار خوانده می‌شوند: مانیتور آن ۲ روز اخیر را می‌خواند و وقتی به گواهی ۳۰ روز یا کمتر مانده باشد، یا وقتی ACM انتشار آن‌ها را متوقف کند چون گواهی منقضی شده است، هشدار می‌دهد. اتصال‌های یک پایگاه دادهٔ RDS با ۹۰٪ سقف اتصال کلاس و موتور آن سنجیده می‌شوند. تا وقتی یک [رویداد تعمیر و نگهداری](/docs/scheduled-maintenance/creating-events) منبعی را در بر دارد، مانیتورهای آن هیچ حادثه یا هشداری باز نمی‌کنند. به برنامهٔ App Service که بررسی سلامت دارد دو مانیتور دیگر هم پیشنهاد می‌شود، روی ۳۰ دقیقهٔ گذشته، چون Azure Monitor متریک آن را پنج‌دقیقه‌ای نگه می‌دارد: یکی برای وقتی که نمونه‌ای در بررسی سلامت رد شود، و یکی برای وقتی که کمتر از نیمی از نمونه‌هایش از آن بگذرند؛ هر حادثه فرمانی برای Azure Cloud Shell می‌دهد که نمونهٔ ردشده را نام می‌برد.
- **هزینهٔ حساب‌ها.** **ابر** > **مخارج** > **هزینه‌ها** مخارج هر روز و اینکه به کجا می‌رود را رسم می‌کند، **ابر** > **مخارج** > **صرفه‌جویی‌ها** راه‌های کم‌تر خرج کردن را فهرست می‌کند، **ابر** > **مخارج** > **بودجه‌ها** پیش از آنکه یک ماه، یک سه‌ماهه یا یک سال بیش از آنچه باید هزینه داشته باشد خبر می‌دهد، و **ابر** > **مخارج** > **پیش‌بینی** می‌گوید ماه‌های آینده در مسیر چه هزینه‌ای هستند: [هزینه‌ها و صرفه‌جویی‌های ابر](/docs/telemetry/cloud-costs).

## اقدام‌های صرفه‌جویی

همین اتصال می‌تواند به OneUptime اجازه دهد صرفه‌جویی‌هایی را که پیدا می‌کند اجرا کند: آن‌هایی که یک مالک تأیید می‌کند، آن‌هایی که یک قاعدهٔ هوش مصنوعی صرفه‌جویی اجرا می‌کند، و توقف‌های یک زمان‌بندی خارج از ساعات کاری ([هزینه‌ها و صرفه‌جویی‌های ابر](/docs/telemetry/cloud-costs#اجرای-صرفهجوییها)). در **فیلدهای بیشتر**، **اقدام‌های صرفه‌جویی** تا وقتی چیز دیگری انتخاب نکنید **خاموش** است و فرمانی که فرم نشان می‌دهد متناسب با آن تغییر می‌کند:

| اقدام‌های صرفه‌جویی | آنچه OneUptime می‌تواند تغییر دهد | آنچه فرمان اضافه می‌کند |
| --- | --- | --- |
| **خاموش** | هیچ: اتصال فقط می‌خواند. | هیچ |
| **توقف، روشن کردن و پاک‌سازی** | متوقف و روشن کردن نمونه‌ها و پایگاه‌های داده، تغییر ولوم gp2 به gp3، حذف دیسک جداشده پس از تصویر لحظه‌ای نهایی و ساختن دوبارهٔ آن از همان، حذف تصویر لحظه‌ای قدیمی یا تصویر بی‌استفاده، و آزاد کردن نشانی بی‌استفاده | AWS: سیاست درون‌خطی `OneUptimeSavingsActions` روی نقش یا کاربر. Azure: نقش سفارشی **OneUptime Savings Actions** روی هر اشتراک. Google Cloud: نقش سفارشی `oneuptimeSavingsActions` روی هر پروژه، و Compute Engine API روشن‌شده |
| **توقف، روشن کردن، پاک‌سازی و تغییر اندازه** | همهٔ موارد بالا، و تغییر اندازهٔ نمونه یا پایگاه داده به اندازهٔ پیشنهادی که آن را دوباره راه‌اندازی می‌کند | همان، همراه با تغییر اندازه |

سیاست و نقش‌ها فقط این اقدام‌ها را اجازه می‌دهند:

| ابر | توقف، روشن کردن و پاک‌سازی | تغییر اندازه |
| --- | --- | --- |
| AWS | `ec2:DescribeInstances`, `ec2:StopInstances`, `ec2:StartInstances`, `ec2:DescribeVolumes`, `ec2:ModifyVolume`, `ec2:CreateSnapshot`, `ec2:DescribeSnapshots`, `ec2:DeleteVolume`, `ec2:CreateVolume`, `ec2:DeleteSnapshot`, `ec2:DescribeAddresses`, `ec2:ReleaseAddress`, `rds:DescribeDBInstances`, `rds:StopDBInstance`, `rds:StartDBInstance`, `ec2:CreateTags` | `ec2:ModifyInstanceAttribute`, `rds:ModifyDBInstance` |
| Azure | `Microsoft.Compute/virtualMachines/read`, `Microsoft.Compute/virtualMachines/deallocate/action`, `Microsoft.Compute/virtualMachines/start/action`, `Microsoft.Compute/disks/read`, `Microsoft.Compute/disks/write`, `Microsoft.Compute/disks/delete`, `Microsoft.Compute/snapshots/read`, `Microsoft.Compute/snapshots/write`, `Microsoft.Compute/snapshots/delete`, `Microsoft.Network/publicIPAddresses/read`, `Microsoft.Network/publicIPAddresses/delete` | `Microsoft.Compute/virtualMachines/write` |
| Google Cloud | `compute.instances.get`, `compute.instances.stop`, `compute.instances.start`, `compute.disks.get`, `compute.disks.createSnapshot`, `compute.snapshots.create`, `compute.snapshots.get`, `compute.disks.delete`, `compute.disks.create`, `compute.snapshots.useReadOnly`, `compute.addresses.get`, `compute.addresses.delete`, `compute.globalAddresses.get`, `compute.globalAddresses.delete`, `compute.images.get`, `compute.images.delete` | `compute.instances.setMachineType` |

در AWS، `ec2:CreateTags` فقط هنگام ساختن تصویر لحظه‌ای یا ولوم مجاز است، تا مشخص شود OneUptime چه چیزی را برای کدام تغییر ساخته است. هیچ چیز خودبه‌خود تغییر نمی‌کند: هر تغییر منتظر تأیید یک مالک، یک قاعدهٔ هوش مصنوعی صرفه‌جویی یا یک زمان‌بندی می‌ماند. برای پس گرفتن دسترسی، **اقدام‌های صرفه‌جویی** را روی **خاموش** بگذارید و سیاست یا نقش را حذف کنید؛ تغییری که پس از آن درخواست شود شکست می‌خورد، دلیلش را می‌گوید و چیزی را تغییر نمی‌دهد.

## اجازه به هوش مصنوعی برای رفع مشکلات

OneUptime AI هنگام بررسی، هر حساب متصل را با همان دسترسی فقط‌خواندنی بالا می‌خواند. برای اینکه مشکلات را هم رفع کند، مانند راه‌اندازی دوبارهٔ یک سرویس، افزایش مقیاس آن یا بازگرداندنش به نسخهٔ قبل، حساب را در **ابر** > **حساب‌ها** باز کنید و در کارت **عامل هوش مصنوعی** در **نمای کلی** آن، **اجازه به هوش مصنوعی برای رفع مشکلات** را انتخاب کنید.

این کادر گفت‌وگو یک پرسش دارد، **هوش مصنوعی تا کجا پیش برود؟** و دو پاسخ: **اول از من بپرسد**، که پیش‌فرض است و در آن OneUptime AI هر اصلاح را پیشنهاد می‌دهد و یک نفر آن را با یک کلیک تأیید می‌کند، یا **مشکلات کم‌خطر را خودش رفع کند**، که در آن تغییرهای بی‌خطر خودبه‌خود اجرا می‌شوند و تغییرهای پرخطرتر همچنان منتظر تأیید می‌مانند. بقیهٔ تنظیمات زیر **فیلدهای بیشتر** یک پیش‌فرض امن دارند. سپس فرمانی را نشان می‌دهد که برای همین حساب نوشته شده است: آن را در AWS CloudShell، Azure Cloud Shell یا Google Cloud Shell اجرا کنید، در حالی که به‌عنوان کسی وارد شده‌اید که می‌تواند در حساب نقش بسازد. این فرمان نقشی می‌سازد که فقط می‌تواند تغییرهای روشن‌شده را انجام دهد، و عامل هوش مصنوعی ابری را با آن در حساب شما راه‌اندازی می‌کند. عامل خودش ظرف چند دقیقه وصل می‌شود و کادر گفت‌وگو همین را نشان می‌دهد: چیزی برای جای‌گذاری برگشتی نیست.

این فرمان کلیدی دارد که فقط برای عامل همین حساب ساخته شده و تا وقتی عامل با آن وصل شود یک روز اعتبار دارد: برای کلید تازه، پنجره را دوباره باز کنید. فقط کسی کلید می‌گیرد که بتواند عامل را بازنشانی کند و حساب را ویرایش کند.

روی حساب AWSی که یک اتصالِ خواننده AWS Organization پیدا کرده است، کادر گفت‌وگو این را هم می‌پرسد: **کدام حساب‌ها؟** گزینهٔ **همهٔ حساب‌های سازمان** با یک فرمان در AWS CloudShell حساب مدیریت، در هر یک از حساب‌هایش یک عامل راه می‌اندازد، هر عامل با کلید خودش و همان نقش با کمترین دسترسی، و نشان می‌دهد عامل کدام حساب‌ها وصل شده است.

عامل تمام ماه در حساب شما اجرا می‌شود، و ابرتان با قیمت‌های اعلام‌شدهٔ خودش صورت‌حساب آن را می‌دهد. در Google Cloud روی یک ماشین مجازی کوچکِ مخصوص خودش اجرا می‌شود، در شبکه‌ای که اجازهٔ ورود به هیچ چیز نمی‌دهد؛ برای پروژه‌ای که سازمانش به هیچ ماشین مجازی‌ای نشانی IP خارجی نمی‌دهد، در **فیلدهای بیشتر**، در **محل اجرای عامل** گزینهٔ **Cloud Run** را انتخاب کنید:

| ابر | چه اجرا می‌شود | حدود |
| --- | --- | --- |
| AWS | یک وظیفهٔ ECS Fargate با ۰٫۲۵ vCPU و ۰٫۵ GB، و نشانی IPv4 عمومی آن، با قیمت‌های `us-east-1` | $۱۳ در ماه |
| Azure | یک replica از Container Apps با ۰٫۲۵ vCPU و ۰٫۵ GiB، پس از سهمیهٔ رایگان ماهانهٔ اشتراک، یعنی ۱۸۰٬۰۰۰ vCPU-ثانیه و ۳۶۰٬۰۰۰ GiB-ثانیه | $۱۴ در ماه |
| Google Cloud | یک ماشین مجازی `e2-micro` در Compute Engine، با دیسک راه‌اندازی استاندارد ۱۰ GB و نشانی IPv4 خارجی آن، با قیمت‌های `us-central1`. ردهٔ رایگان Google Cloud یک ماشین مجازی `e2-micro` را در ماه در `us-central1`، `us-west1` و `us-east1` پوشش می‌دهد | $۱۰ در ماه |
| Google Cloud، روی Cloud Run | یک نمونهٔ Cloud Run با ۱ vCPU و ۰٫۵ GiB و CPU همیشه تخصیص‌یافته، که یک vCPU کامل را می‌گیرد، پس از ردهٔ رایگان ماهانه، یعنی ۲۴۰٬۰۰۰ vCPU-ثانیه و ۴۵۰٬۰۰۰ GiB-ثانیه | $۴۵ در ماه |

آنچه عامل می‌تواند تغییر دهد، اینکه هر تغییر چگونه سطح‌بندی و بازگردانده می‌شود، و اینکه لاگ‌هایش را چگونه بخوانید: [عامل‌های هوش مصنوعی زیرساخت](/docs/ai/infrastructure-ai-agents#در-یک-حساب-ابری).

## عیب‌یابی

:::details آزمایش می‌گوید کلید یا راز پذیرفته نشد
همهٔ آنچه فرمان چاپ کرد را کپی کنید و دوباره جای‌گذاری کنید. کلیدی که یک دقیقه پیش ساخته شده ممکن است یک دقیقه طول بکشد تا کار کند. راز منقضی‌شدهٔ Azure هم پذیرفته نمی‌شود: فرمان را دوباره اجرا کنید.
:::

:::details آزمایش وارد می‌شود، اما نمی‌تواند بخواند
فرمان را دوباره اجرا کنید: نقش‌هایی را که OneUptime نیاز دارد اعطا می‌کند. در AWS، فرمانی را اجرا کنید که فرم برای همین پروژه نشان می‌دهد: نقشی که برای پروژهٔ دیگری ساخته شده به شناسهٔ خارجی آن پروژه اعتماد دارد، نه به شناسهٔ این پروژه.
:::

:::details نقش اجازه می‌دهد OneUptime بدون شناسهٔ خارجی پروژهٔ شما وارد شود
سیاست اعتماد آن با شرط `sts:ExternalId` شناسهٔ خارجی پروژهٔ شما را نمی‌خواهد، پس هر پروژه‌ای که ARN نقش را بداند می‌تواند حساب شما را از راه OneUptime بخواند، و OneUptime از این نقش استفاده نمی‌کند. شرطی را که پیام نشان می‌دهد به بخشی از سیاست اعتماد بیفزایید که به OneUptime اعتماد می‌کند، یا فرمان را دوباره اجرا کنید و نقشی را که چاپ می‌کند وصل کنید. آزمایش نقش را بی‌درنگ دوباره بررسی می‌کند، و همین که قبول شود، خواندن‌ها بی‌درنگ از نقش استفاده می‌کنند؛ بدون آزمایش، خواندن‌ها ظرف یک ساعت آن را دوباره بررسی می‌کنند.
:::

:::details Google Cloud اجازه نمی‌دهد فرمان کلید بسازد
یک خط‌مشی سازمانی، `iam.disableServiceAccountKeyCreation`، می‌تواند کلیدهای حساب سرویس را ممنوع کند. از مدیر سازمانتان برای این پروژه استثنا بخواهید، یا [متریک‌ها را با Collector خودتان بفرستید](/docs/telemetry/cloud-resources).
:::

:::details هیچ منبعی نمایش داده نمی‌شود
نخستین خواندن همهٔ منابع حساب را فهرست می‌کند، چه متریک گزارش دهند چه نه. اگر اتصالی کار نمی‌کند، **مشاهدهٔ خطا** در **ابر** > **اتصال** می‌گوید چرا آخرین خواندنش ناموفق بود.
:::

:::details برخی از حساب‌های سازمان نیستند
یک اتصال حداکثر ۵۰ حساب، اشتراک یا پروژه را می‌خواند، و هر خواندن وقتی بیشتر باشند این را می‌گوید. بقیه را با یک اتصال جداگانه متصل کنید.
:::

:::details یک خواندن هشدار دارد
خواندنی که کار می‌کند هم ممکن است چیزی را جا بیندازد، مثلاً متریکی که ابر برای برخی منابع برنگرداند، یا صف‌های یک فضای نام فراتر از ۱٬۰۰۰ تای نخست. آن‌گاه در **ابر** > **اتصال**، وضعیت اتصال می‌گوید آخرین خواندنش چند هشدار داشت: آن‌ها را انتخاب کنید تا هر کدام را بخوانید. هشداری که می‌گوید Azure Monitor نتوانست برخی منابع را شناسایی کند، آن‌ها را همراه با پاسخ Azure نام می‌برد: Azure Monitor متریکی از آن‌ها ندارد، پس تنها یک روز بعد دوباره خواسته می‌شوند، در حالی که بقیه مثل همیشه خوانده می‌شوند.
:::

## گام‌های بعدی

:::cards
- [منابع ابری](/docs/telemetry/cloud-resources): به‌جای آن Collector خودتان را با OpenTelemetry اجرا کنید، یا متریک‌های CloudWatch را جریانی بفرستید.
- [استقرارها و تغییرها](/docs/telemetry/change-events): هر تغییری که OneUptime ثبت می‌کند، و اینکه OneUptime AI چگونه آن‌ها را می‌خواند.
- [مانیتور متریک‌ها](/docs/monitor/metrics-monitor): بر اساس متریک‌های یک منبع هشدار بگیرید.
:::
