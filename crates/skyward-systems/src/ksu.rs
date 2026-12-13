//! Installed KernelSU modules. KernelSU reads their `disable` markers at boot.

use anyhow::{Context, Result, ensure};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const MODULES: &str = "/data/adb/modules";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ksu {
    /// The directory name, never a path taken from module.prop.
    pub id: String,
    pub name: String,
    pub version: String,
    pub enabled: bool,
}

/// Keep each directory open so replacing it with a symlink cannot redirect
/// subsequent reads or marker changes.
struct Directory(File);

impl Directory {
    fn open(path: &Path) -> io::Result<Self> {
        File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)
            .map(Self)
    }

    fn path(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.0.as_raw_fd()))
    }

    fn module(&self, id: &str) -> Result<Self> {
        ensure!(
            !id.is_empty()
                && !id.starts_with('.')
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-')),
            "invalid module id"
        );
        let dir = Self::open(&self.path().join(id))?;
        ensure!(!dir.marker("remove")?, "module {id} is pending removal");
        Ok(dir)
    }

    fn marker(&self, name: &str) -> Result<bool> {
        match fs::symlink_metadata(self.path().join(name)) {
            Ok(meta) => {
                ensure!(meta.is_file(), "invalid {name} marker");
                Ok(true)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    fn info(&self, id: &str) -> Result<Ksu> {
        let path = self.path().join("module.prop");
        ensure!(
            fs::symlink_metadata(&path)?.is_file(),
            "invalid module.prop"
        );
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let mut props = String::new();
        file.take(65537).read_to_string(&mut props)?;
        ensure!(props.len() <= 65536, "module.prop too large");
        let mut name = id;
        let mut version = "";
        for line in props.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "name" if !value.is_empty() => name = value,
                "version" => version = value,
                _ => {}
            }
        }
        Ok(Ksu {
            id: id.into(),
            name: name.into(),
            version: version.into(),
            enabled: !self.marker("disable")?,
        })
    }
}

/// List installed modules, omitting incomplete installs and pending removals.
pub fn modules() -> Result<Vec<Ksu>> {
    modules_in(Path::new(MODULES))
}

fn modules_in(root: &Path) -> Result<Vec<Ksu>> {
    let root = match Directory::open(root) {
        Ok(root) => root,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("open {}", root.display())),
    };
    let mut modules = Vec::new();
    for entry in fs::read_dir(root.path())? {
        let Ok(id) = entry?.file_name().into_string() else {
            continue;
        };
        if let Ok(module) = root.module(&id).and_then(|dir| dir.info(&id)) {
            modules.push(module);
        }
    }
    modules.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
    Ok(modules)
}

/// Change only the selected module's `disable` marker for the next boot.
pub fn set_enabled(id: &str, enabled: bool) -> Result<()> {
    set_enabled_in(Path::new(MODULES), id, enabled).with_context(|| format!("change module {id}"))
}

fn set_enabled_in(root: &Path, id: &str, enabled: bool) -> Result<()> {
    let dir = Directory::open(root)?.module(id)?;
    if dir.info(id)?.enabled != enabled {
        let marker = dir.path().join("disable");
        if enabled {
            fs::remove_file(marker)?;
        } else {
            File::create_new(marker)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn install(root: &Path, id: &str, props: &str) -> PathBuf {
        let dir = root.join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("module.prop"), props).unwrap();
        dir
    }

    #[test]
    fn lists_installed_modules_by_name_and_uses_directory_ids() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("modules");
        assert!(modules_in(&root).unwrap().is_empty());
        install(&root, "alpha", "versionCode=123\n");
        let beta = install(
            &root,
            "beta-2.0",
            "id=../alpha\r\n name = A=B \r\nversion=v2\r\n",
        );
        fs::write(beta.join("disable"), "").unwrap();
        fs::create_dir(root.join("incomplete")).unwrap();
        assert_eq!(
            modules_in(&root).unwrap(),
            vec![
                Ksu {
                    id: "beta-2.0".into(),
                    name: "A=B".into(),
                    version: "v2".into(),
                    enabled: false
                },
                Ksu {
                    id: "alpha".into(),
                    name: "alpha".into(),
                    version: String::new(),
                    enabled: true
                },
            ]
        );
    }

    #[test]
    fn toggles_are_idempotent_and_never_cancel_removal() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = install(root, "example", "name=Example");
        for enabled in [false, false, true, true] {
            set_enabled_in(root, "example", enabled).unwrap();
            assert_eq!(dir.join("disable").exists(), !enabled);
        }
        fs::write(dir.join("remove"), "").unwrap();
        assert!(modules_in(root).unwrap().is_empty());
        assert!(set_enabled_in(root, "example", false).is_err());
        assert!(dir.join("remove").is_file());
        assert!(!dir.join("disable").exists());
    }

    #[test]
    fn rejects_traversal_and_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("modules");
        let outside = install(tmp.path(), "outside", "name=Outside");
        let dir = install(&root, "example", "name=Example");
        symlink(&outside, root.join("link")).unwrap();
        symlink(outside.join("module.prop"), dir.join("disable")).unwrap();
        fs::create_dir(root.join("fake")).unwrap();
        symlink(outside.join("module.prop"), root.join("fake/module.prop")).unwrap();
        for id in [
            "",
            ".",
            "..",
            "../outside",
            "link",
            "example",
            "fake",
            outside.to_str().unwrap(),
        ] {
            assert!(set_enabled_in(&root, id, false).is_err());
        }
        assert!(set_enabled_in(&root, "example", true).is_err());
        assert!(modules_in(&root).unwrap().is_empty());
        assert!(!outside.join("disable").exists());
        assert_eq!(
            fs::read_to_string(outside.join("module.prop")).unwrap(),
            "name=Outside"
        );
    }
}
