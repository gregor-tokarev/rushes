use serde::Deserialize;

use crate::error::{Error, Result};
use crate::version::Version;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub page_url: String,
    pub assets: Vec<Asset>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: Option<[u8; 32]>,
}

impl Release {
    pub(crate) fn from_github_json(json: &str) -> Result<Self> {
        let release: GithubRelease =
            serde_json::from_str(json).map_err(|error| Error::Protocol(format!("not a release: {error}")))?;
        let version = Version::parse(&release.tag_name)
            .ok_or_else(|| Error::Protocol(format!("release tag {:?} isn't a version", release.tag_name)))?;
        let assets = release
            .assets
            .into_iter()
            .map(|asset| Asset {
                sha256: asset.digest.as_deref().and_then(parse_sha256),
                name: asset.name,
                url: asset.browser_download_url,
                size: asset.size,
            })
            .collect();
        Ok(Self { version, page_url: release.html_url, assets })
    }

    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|asset| asset.name == name)
    }
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
    digest: Option<String>,
}

fn parse_sha256(digest: &str) -> Option<[u8; 32]> {
    let hex = digest.strip_prefix("sha256:")?;
    if hex.len() != 64 {
        return None;
    }
    let mut bytes = [0; 32];
    for (byte, pair) in bytes.iter_mut().zip(hex.as_bytes().chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(bytes)
}
