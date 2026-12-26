-- Telemetry wrote the host that it reports over the device that a device manager imports, on the item
-- that both of them are (#20450). The item of a device that is still there names the device again.
UPDATE public."InventoryItem" AS i
SET "resourceType" = 'ManagedDevice', "resourceId" = d."_id", "updatedAt" = now()
FROM public."ManagedDevice" AS d
WHERE d."inventoryItemId" = i."_id" AND d."deletedAt" IS NULL
  AND i."source" = 'inventory' AND i."resourceType" = 'Host';

-- One whose device was deleted since, alone or with its connection, stayed mirrored, with what the
-- device manager said of it. It is telemetry's: discovered, and removed once it is silent for long.
UPDATE public."InventoryItem"
SET "source" = 'discovered',
    "descriptiveAttributes" = "descriptiveAttributes" - ARRAY[
      'esper.device.id', 'esper.device.name', 'esper.group',
      'intune.device.id', 'intune.device.name', 'intune.group',
      'workspaceone.device.id', 'workspaceone.device.name', 'workspaceone.group',
      'soti.device.id', 'soti.device.name', 'soti.group'],
    "updatedAt" = now()
WHERE "source" = 'inventory' AND "resourceType" = 'Host';
