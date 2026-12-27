# What the events of a domain look like: the provider's own description of each,
# public recordings of domain controllers (CC0), and what a query picks of them.
$ErrorActionPreference = 'Stop'
$ids = 4647, 4662, 4706, 4707, 4716, 4719, 4739, 4769, 5136, 5137, 5141
$out = Join-Path (Get-Location) 'out'
New-Item -ItemType Directory -Force $out | Out-Null

$described = (Get-WinEvent -ListProvider Microsoft-Windows-Security-Auditing).Events | Where-Object { $_.Id -in $ids }
$described | ForEach-Object { "===== $($_.Id) version $($_.Version)"; $_.Template; $_.Description } | Out-File "$out\templates.txt" -Encoding utf8
"templates: $(@($described).Count)"

New-Item -ItemType Directory -Force C:\e | Out-Null
Invoke-WebRequest 'https://codeload.github.com/mdecrevoisier/EVTX-to-MITRE-Attack/zip/refs/heads/master' -OutFile C:\e\1.zip
Expand-Archive C:\e\1.zip C:\e\1

$security = "Provider[@Name='Microsoft-Windows-Security-Auditing']"
$selects = [ordered]@{
  plain      = "*[System[$security and (EventID=4647 or EventID=4706 or EventID=4707 or EventID=4716 or EventID=4739)]]"
  tickets    = "*[System[$security and EventID=4769] and EventData[Data[@Name='TicketEncryptionType']='0x17' and Data[@Name='Status']='0x0' and Data[@Name='ServiceName']!='krbtgt']]"
  tickets23  = "*[System[$security and EventID=4769] and EventData[Data[@Name='TicketEncryptionType']=23]]"
  copies     = "*[System[$security and EventID=4662] and EventData[Data[@Name='AccessMask']='0x100' and Data[@Name='ObjectType']='%{19195a5b-6da0-11d0-afd3-00c04fd930c9}']]"
  copiesmask = "*[System[$security and EventID=4662] and EventData[Data[@Name='AccessMask']='0x100']]"
  policies   = "*[System[$security and (EventID=5136 or EventID=5137 or EventID=5141)] and EventData[Data[@Name='ObjectClass']='groupPolicyContainer' or Data[@Name='AttributeLDAPDisplayName']='gPLink']]"
}

$events = [System.Collections.Generic.List[string]]::new()
$picked = [System.Collections.Generic.List[string]]::new()
$counts = @{}
# Under plain names: a filter is XML, and a name with '&' or a bracket is not.
New-Item -ItemType Directory -Force C:\e\plain | Out-Null
$number = 0
$names = @{}
foreach ($original in Get-ChildItem C:\e\1 -Recurse -Filter *.evtx) {
  $number++
  $names["$number.evtx"] = $original.Name
  Copy-Item -LiteralPath $original.FullName "C:\e\plain\$number.evtx"
}
"files: $number"
foreach ($file in Get-ChildItem C:\e\plain -Filter *.evtx) {
  $of = Get-WinEvent -FilterHashtable @{ Path = $file.FullName; Id = $ids } -ErrorAction SilentlyContinue
  $of = @($of | Where-Object { $_.ProviderName -eq 'Microsoft-Windows-Security-Auditing' })
  if ($of.Count -eq 0) { continue }
  foreach ($event in $of) {
    $counts["$($event.Id)"] = 1 + $counts["$($event.Id)"]
    if ($events.Count -lt 6000) { $events.Add((@{ file = $names[$file.Name]; id = $event.Id; record = $event.RecordId; xml = $event.ToXml() } | ConvertTo-Json -Compress)) }
  }
  foreach ($name in $selects.Keys) {
    try { $got = @(Get-WinEvent -Path $file.FullName -FilterXPath $selects[$name] -ErrorAction Stop) }
    catch { if ("$_" -notlike '*No events were found*') { "refused $name in $($names[$file.Name]): $_" }; $got = @() }
    foreach ($event in $got) { $picked.Add("$name`t$($event.Id)`t$($event.RecordId)`t$($names[$file.Name])") }
  }
}
$events | Out-File "$out\events.jsonl" -Encoding utf8
$picked | Out-File "$out\picked.tsv" -Encoding utf8
$counts.GetEnumerator() | Sort-Object Name | ForEach-Object { "$($_.Name): $($_.Value)" }
"picked: $($picked.Count)"
