//! One read's session with a connection's service, whichever it is (Node's
//! `DeviceManagementConnectorRegistry` and `DeviceManagementSession`).

use super::api::{Api, Budget, Failure, Stop};
use super::device::{FleetRead, Platform, Provider, ProviderApp};
use super::settings::Settings;
use super::transport::Transport;
use super::{esper, intune, soti, workspace_one};
use chrono::{DateTime, Utc};
use ou_workers::execution::JobDeadline;
use std::sync::Arc;

/// A session.
#[derive(Debug)]
pub struct Session {
    api: Api,
}

impl Session {
    /// Opens one: nothing is sent until something is asked.
    pub fn open(
        settings: Settings,
        transport: Arc<dyn Transport>,
        budget: Budget,
    ) -> Result<Self, Failure> {
        Ok(Self {
            api: Api::new(settings, transport, budget)?,
        })
    }

    /// The same, which asks nothing more once `job` ends.
    #[must_use]
    pub fn within(self, job: &JobDeadline) -> Self {
        Self {
            api: self.api.within(job),
        }
    }

    /// The fleet, with the check-ins since `check_in_since` where the service keeps them
    /// apart.
    pub async fn read_fleet(&mut self, check_in_since: DateTime<Utc>) -> Result<FleetRead, Stop> {
        match self.api.provider() {
            Provider::Esper => esper::read_fleet(&mut self.api, check_in_since).await,
            Provider::Intune => intune::read_fleet(&mut self.api).await,
            Provider::WorkspaceOne => workspace_one::read_fleet(&mut self.api).await,
            Provider::Soti => soti::read_fleet(&mut self.api).await,
        }
    }

    /// Whether one device's last check-in can be asked for.
    pub fn reads_check_ins(&self) -> bool {
        self.api.provider() == Provider::Esper
    }

    /// When one device last checked in.
    pub async fn read_check_in(&mut self, device_id: &str) -> Result<Option<DateTime<Utc>>, Stop> {
        match self.api.provider() {
            Provider::Esper => esper::read_check_in(&mut self.api, device_id).await,
            _ => Ok(None),
        }
    }

    /// Whether a device's battery is asked for on its own.
    pub fn reads_battery_of(&self, platform: Platform) -> bool {
        self.api.provider() == Provider::Intune && intune::reads_battery_of(platform)
    }

    /// One device's battery.
    pub async fn read_battery(&mut self, device_id: &str) -> Result<Option<i32>, Stop> {
        intune::read_battery(&mut self.api, device_id).await
    }

    /// Whether the service tells the apps of such a device.
    pub fn reads_apps_of(&self, platform: Platform) -> bool {
        self.api.provider() != Provider::Esper || platform == Platform::Android
    }

    /// The devices whose apps the service lets one read ask for, where it says.
    pub fn max_app_devices(&self) -> Option<usize> {
        (self.api.provider() == Provider::WorkspaceOne)
            .then_some(workspace_one::MAX_APP_DEVICES_PER_READ)
    }

    /// The apps on a device.
    pub async fn read_apps(
        &mut self,
        enterprise_id: &str,
        device_id: &str,
    ) -> Result<Vec<ProviderApp>, Stop> {
        match self.api.provider() {
            Provider::Esper => esper::read_apps(&mut self.api, enterprise_id, device_id).await,
            Provider::Intune => intune::read_apps(&mut self.api, device_id).await,
            Provider::WorkspaceOne => workspace_one::read_apps(&mut self.api, device_id).await,
            Provider::Soti => soti::read_apps(&mut self.api, device_id).await,
        }
    }

    /// Requests made.
    pub fn request_count(&self) -> usize {
        self.api.request_count()
    }

    /// Whether the service asked for fewer.
    pub fn was_rate_limited(&self) -> bool {
        self.api.was_rate_limited()
    }

    /// Whether the read may still make so many requests.
    pub fn has_budget_for(&self, requests: usize) -> bool {
        self.api.has_budget_for(requests)
    }
}
