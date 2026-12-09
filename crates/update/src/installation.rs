use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::version::Version;

const STAGING_DIR: &str = ".rushes-update";
pub(crate) const EXECUTABLE: &str = "rushes";
#[cfg(target_os = "macos")]
pub(crate) const BUNDLE: &str = "Rushes.app";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Installation {
    MacApp { bundle: PathBuf },
    AppImage { file: PathBuf },
    Prefix { prefix: PathBuf },
}

impl Installation {
    pub fn detect() -> Option<Self> {
        let exe = env::current_exe().ok()?;
        let exe = exe.canonicalize().unwrap_or(exe);
        if cfg!(target_os = "macos") {
            let macos = exe.parent()?;
            let contents = macos.parent()?;
            let bundle = contents.parent()?;
            let is_bundle = macos.file_name()? == "MacOS"
                && contents.file_name()? == "Contents"
                && bundle.extension().is_some_and(|ext| ext == "app");
            return is_bundle.then(|| Installation::MacApp { bundle: bundle.to_path_buf() });
        }
        if cfg!(target_os = "linux") {
            if let (Some(file), Some(appdir)) = (env::var_os("APPIMAGE"), env::var_os("APPDIR"))
                && !file.is_empty()
                && exe.starts_with(&appdir)
            {
                return Some(Installation::AppImage { file: PathBuf::from(file) });
            }
            let bin = exe.parent()?;
            let prefix = bin.parent()?;
            let from_tarball = bin.file_name()? == "bin"
                && exe.file_name() == Some(EXECUTABLE.as_ref())
                && prefix.join(format!("share/applications/{EXECUTABLE}.desktop")).is_file();
            return from_tarball.then(|| Installation::Prefix { prefix: prefix.to_path_buf() });
        }
        None
    }

    pub fn path(&self) -> &Path {
        match self {
            Installation::MacApp { bundle } => bundle,
            Installation::AppImage { file } => file,
            Installation::Prefix { prefix } => prefix,
        }
    }

    pub(crate) fn asset_name(&self, version: &Version) -> String {
        let arch = env::consts::ARCH;
        match self {
            Installation::MacApp { .. } => format!("Rushes-{version}-macos-universal.dmg"),
            Installation::AppImage { .. } => format!("Rushes-{version}-{arch}.AppImage"),
            Installation::Prefix { .. } => format!("rushes-{version}-linux-{arch}.tar.gz"),
        }
    }

    pub(crate) fn staging_dir(&self) -> PathBuf {
        let parent = match self {
            Installation::MacApp { bundle } => bundle.parent(),
            Installation::AppImage { file } => file.parent(),
            Installation::Prefix { prefix } => Some(prefix.as_path()),
        };
        parent.unwrap_or(Path::new("/")).join(STAGING_DIR)
    }

    pub(crate) fn check_writable(&self) -> io::Result<()> {
        let staging = self.staging_dir();
        fs::create_dir_all(&staging)?;
        let probe = staging.join(format!(".rushes-probe-{}", std::process::id()));
        let written = fs::write(&probe, b"");
        let _ = fs::remove_file(&probe);
        let _ = fs::remove_dir(&staging);
        written?;
        if let Installation::Prefix { prefix } = self {
            let probe = prefix.join("bin").join(format!(".rushes-probe-{}", std::process::id()));
            fs::write(&probe, b"")?;
            let _ = fs::remove_file(&probe);
        }
        Ok(())
    }

    pub(crate) fn start_after_exit(&self) -> io::Result<()> {
        let command = match self {
            Installation::MacApp { bundle } => {
                let mut cmd = Command::new("/usr/bin/open");
                cmd.arg(bundle);
                cmd
            }
            Installation::AppImage { file } => Command::new(file),
            Installation::Prefix { prefix } => Command::new(prefix.join("bin").join(EXECUTABLE)),
        };
        crate::relaunch::run_after_exit(std::process::id(), &command)
    }
}
