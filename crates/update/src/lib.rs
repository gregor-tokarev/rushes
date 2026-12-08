//! Keeps an installed copy of Rushes up to date with its releases on GitHub.

mod download;
mod error;
mod install;
mod installation;
mod relaunch;
mod release;
mod version;

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use ureq::Agent;

pub use error::{Error, Result};
pub use installation::Installation;
pub use release::{Asset, Release};
pub use version::Version;

pub const RELEASES_URL: &str = "https://api.github.com/repos/gregor-tokarev/rushes/releases/latest";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    pub release: Release,
    pub delivery: Delivery,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Delivery {
    Install(Asset),
    Manual(ManualReason),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManualReason {
    NotInstalled,
    ReadOnly(PathBuf),
    NoFile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Downloading { received: u64, total: u64 },
    Installing,
}

pub struct Updater {
    current: Version,
    installation: Option<Installation>,
    agent: Agent,
}

impl Updater {
    pub fn for_running_copy(current: Version) -> Self {
        let agent = Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .timeout_recv_body(Some(Duration::from_secs(30 * 60)))
            .user_agent(concat!("rushes/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Self { current, installation: Installation::detect(), agent }
    }

    pub fn current(&self) -> &Version {
        &self.current
    }

    pub fn installation(&self) -> Option<&Installation> {
        self.installation.as_ref()
    }

    fn latest_release(&self) -> Result<Release> {
        let mut response = self
            .agent
            .get(RELEASES_URL)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .call()?;
        let status = response.status().as_u16();
        let body = response.body_mut().read_to_string()?;
        if !(200..300).contains(&status) {
            let message = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|json| json.get("message")?.as_str().map(str::to_owned))
                .unwrap_or_default();
            return Err(Error::Status { status, message });
        }
        Release::from_github_json(&body)
    }

    pub fn check(&self, newer_than: &Version) -> Result<Option<Update>> {
        let release = self.latest_release()?;
        if release.version <= *newer_than {
            return Ok(None);
        }
        let delivery = self.delivery(&release);
        Ok(Some(Update { release, delivery }))
    }

    fn delivery(&self, release: &Release) -> Delivery {
        let Some(installation) = &self.installation else {
            return Delivery::Manual(ManualReason::NotInstalled);
        };
        let Some(asset) = release.asset(&installation.asset_name(&release.version)) else {
            return Delivery::Manual(ManualReason::NoFile);
        };
        match installation.check_writable() {
            Ok(()) => Delivery::Install(asset.clone()),
            Err(_) => {
                let folder = match installation {
                    Installation::Prefix { prefix } => prefix.as_path(),
                    other => other.path().parent().unwrap_or(other.path()),
                };
                Delivery::Manual(ManualReason::ReadOnly(folder.to_path_buf()))
            }
        }
    }

    pub fn install(&self, asset: &Asset, progress: &mut dyn FnMut(Progress), cancel: &AtomicBool) -> Result<()> {
        let Some(installation) = &self.installation else {
            return Err(Error::Tool("this copy of Rushes wasn’t installed from a release".into()));
        };
        let staging = installation.staging_dir();
        let _ = fs::remove_dir_all(&staging);
        fs::create_dir_all(&staging).map_err(|error| Error::io("cannot prepare the update", error))?;
        let file = staging.join(&asset.name);
        let result = download::download(
            &self.agent,
            asset,
            &file,
            &mut |received, total| progress(Progress::Downloading { received, total }),
            cancel,
        )
        .and_then(|()| {
            progress(Progress::Installing);
            install::install(installation, &file)
        });
        let _ = fs::remove_dir_all(&staging);
        result
    }

    pub fn relaunch_after_exit(&self) -> io::Result<()> {
        let Some(installation) = &self.installation else {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "this copy wasn’t installed from a release"));
        };
        installation.start_after_exit()
    }
}
