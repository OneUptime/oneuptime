-- A database found in a pod or a container is filed under Kubernetes, Docker or Podman again
-- (#15136). DatabaseServer:DiscoverContainerDatabases stored kubernetes-inventory,
-- docker-inventory and podman-inventory, where Node stored kubernetes, docker and podman
-- (DatabaseServerDiscoverySource), the values the Databases list's filter, a database's
-- Overview and its feed line read. Only the rows with those values change.
UPDATE public."DatabaseServer" SET "discoverySource" = 'kubernetes' WHERE "discoverySource" = 'kubernetes-inventory';
UPDATE public."DatabaseServer" SET "discoverySource" = 'docker' WHERE "discoverySource" = 'docker-inventory';
UPDATE public."DatabaseServer" SET "discoverySource" = 'podman' WHERE "discoverySource" = 'podman-inventory';
