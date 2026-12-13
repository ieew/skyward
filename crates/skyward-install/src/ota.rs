//! update_engine_sideload, the phone's own program that applies an A/B
//! update package: how it is started, and what it reports while it works.

use crate::package::Update;
use anyhow::{ensure, Context, Result};
use std::fs;
use std::path::Path;
use std::process::Command;

/// Where the recovery ramdisk keeps it.
pub const PROGRAM: &str = "/system/bin/update_engine_sideload";

/// Where the installed system's own build is copied into memory before
/// the system partitions come off the tree. That build knows the phone's
/// super can be more than one block device, which the ramdisk's own does
/// not: its liblp measures every extent against the first one alone.
pub const STAGE: &str = "/skyward/ue";
const STAGED_PROGRAM: &str = "/skyward/ue/update_engine_sideload";
const STAGED_CONFIG: &str = "/skyward/ue/ld.config.txt";
const SYSTEM_PROGRAM: &str = "/mnt/system/bin/update_engine_sideload";
const SYSTEM_LIB64: &str = "/mnt/system/system/lib64";
const SYSTEM_BOOTSTRAP: &str = "/mnt/system/system/lib64/bootstrap";
const SYSTEM_MOUNT: &str = "/mnt/system";
const SYSTEM_FILESYSTEM: &str = "erofs";
const LINKER: &str = "/system/bin/linker64";

/// The program to run: the staged copy of the installed system's when one
/// was made, else the recovery's own.
pub fn program() -> &'static str {
    if Path::new(STAGED_PROGRAM).exists() { STAGED_PROGRAM } else { PROGRAM }
}

/// The linker configuration the staged program runs under, where one was
/// written: it points at the libraries copied beside the program.
pub fn staged_config() -> Option<&'static str> {
    if Path::new(STAGED_CONFIG).exists() { Some(STAGED_CONFIG) } else { None }
}

/// Copy the installed system's own update_engine and every library it
/// links into memory, so the update can run after its partitions are
/// unmounted. Nothing is staged where the installed system has no such
/// build, or where it is not mounted and cannot be.
pub fn stage() -> Result<()> {
    if !Path::new(SYSTEM_PROGRAM).exists() {
        mount_system()?;
    }
    ensure!(Path::new(SYSTEM_PROGRAM).exists(), "{SYSTEM_PROGRAM} is not there");
    let staging = Path::new(STAGE);
    let libs = staging.join("lib64");
    fs::create_dir_all(&libs).with_context(|| format!("make {}", libs.display()))?;
    // What the linker finds its libraries with while the installed system
    // is still mounted.
    let probe = staging.join("probe.config");
    fs::write(
        &probe,
        format!(
            "[recovery]\n\
             namespace.default.isolated = false\n\
             namespace.default.search.paths = {SYSTEM_LIB64}\n\
             namespace.default.search.paths += {SYSTEM_BOOTSTRAP}\n\
             namespace.default.search.paths += /system/lib64\n\
             namespace.default.permitted.paths = {SYSTEM_MOUNT}\n\
             namespace.default.permitted.paths += /system\n\
             namespace.default.permitted.paths += /vendor\n\
             namespace.default.permitted.paths += /apex\n"
        ),
    )
    .with_context(|| format!("write {}", probe.display()))?;
    let listed = Command::new(LINKER)
        .args(["--list", SYSTEM_PROGRAM])
        .env("LD_CONFIG_FILE", &probe)
        .output()
        .with_context(|| format!("have {LINKER} list what {SYSTEM_PROGRAM} needs"))?;
    ensure!(
        listed.status.success(),
        "the linker listed nothing: {}",
        String::from_utf8_lossy(&listed.stderr).trim()
    );
    fs::copy(SYSTEM_PROGRAM, staging.join("update_engine_sideload"))
        .with_context(|| format!("copy {SYSTEM_PROGRAM}"))?;
    for line in String::from_utf8_lossy(&listed.stdout).lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let from = Path::new(line);
        let name = from.file_name().with_context(|| format!("{line} names no file"))?;
        if libs.join(name).exists() {
            continue;
        }
        fs::copy(from, libs.join(name)).with_context(|| format!("copy {line}"))?;
    }
    // What the staged program finds its libraries with once the installed
    // system is gone.
    fs::write(
        staging.join("ld.config.txt"),
        format!(
            "[recovery]\n\
             namespace.default.isolated = false\n\
             namespace.default.search.paths = {}\n\
             namespace.default.search.paths += /system/lib64\n\
             namespace.default.permitted.paths = {}\n\
             namespace.default.permitted.paths += /system\n\
             namespace.default.permitted.paths += /vendor\n\
             namespace.default.permitted.paths += /apex\n",
            libs.display(),
            staging.display()
        ),
    )
    .with_context(|| format!("write {}", staging.join("ld.config.txt").display()))?;
    fs::remove_file(&probe).ok();
    Ok(())
}

/// Mount the installed system where the phone's own table mounts it, when
/// the recovery left it off.
fn mount_system() -> Result<()> {
    let at = Path::new(SYSTEM_MOUNT);
    if skyward_block::mount::is_mount_point(at)? {
        return Ok(());
    }
    let slot = skyward_vab::current_slot()?.context("not an A/B phone")?;
    let device = Path::new(skyward_block::BY_NAME).join(format!("system{}", slot.suffix()));
    skyward_block::mount::mount(&device, at, SYSTEM_FILESYSTEM, &["ro".to_string()])
        .with_context(|| format!("mount {} on {}", device.display(), at.display()))
}

/// Its arguments for `update`, read from the file `package`; it writes
/// its status lines to `status_fd`.
pub fn arguments(package: &str, update: &Update, status_fd: i32) -> Vec<String> {
    vec![
        format!("--payload=file://{package}"),
        format!("--offset={}", update.payload_offset),
        format!("--headers={}", update.properties),
        format!("--status_fd={status_fd}"),
    ]
}

/// A line it writes to the status descriptor that matters here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Step 1 writes the partitions; step 2 runs the package's last steps,
    /// after the written partitions are read back.
    Step(u32),
    /// It failed with this error code.
    Error(i32),
}

pub fn status(line: &str) -> Option<Status> {
    let text = line.strip_prefix("ui_print ")?;
    if let Some(step) = text.strip_prefix("Step ") {
        return step.split_once('/')?.0.parse().ok().map(Status::Step);
    }
    let code = text.strip_prefix("Error applying update: ")?;
    code.split_whitespace().next()?.parse().ok().map(Status::Error)
}

/// What its log on stderr tells beyond the status lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Log {
    /// A partition the payload writes, listed once before writing starts.
    Partition(String),
    /// Super has no room for snapshots, so it writes over the partitions
    /// of the slot the phone runs from.
    Overwriting,
    /// It started reading back the `index`th partition it wrote, from 0.
    Hashing { index: usize, partition: String },
}

pub fn log(line: &str) -> Option<Log> {
    if let Some(rest) = after(line, "PartitionInfo new ") {
        let (name, _) = rest.split_once(' ')?;
        return Some(Log::Partition(name.to_string()));
    }
    if line.contains("Will overwrite existing partitions.") {
        return Some(Log::Overwriting);
    }
    let rest = after(line, "Hashing partition ")?;
    let (index, rest) = rest.split_once(" (")?;
    let (name, _) = rest.split_once(')')?;
    Some(Log::Hashing { index: index.parse().ok()?, partition: name.to_string() })
}

fn after<'a>(line: &'a str, marker: &str) -> Option<&'a str> {
    line.find(marker).map(|at| &line[at + marker.len()..])
}

/// What an update_engine error code comes down to for whoever installs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// The package is not signed with the keys this phone trusts.
    Signature,
    /// The package is damaged.
    Damaged,
    /// It is older than what the recovery allows.
    Older,
    /// Super has no room for the new partitions.
    NoSpace,
    /// Reading the package failed: the computer stopped sending.
    Transfer,
    /// Writing a partition failed.
    Write,
    /// The written partitions read back wrong.
    Verify,
    /// The package's own last step failed.
    PostInstall,
    /// The package is in a format this update_engine does not know.
    Unsupported,
    Other,
}

impl Trouble {
    pub fn of(code: i32) -> Trouble {
        match code {
            12 | 18 | 22 | 24 | 25 | 26 | 33 | 39 => Trouble::Signature,
            10 | 11 | 21 | 23 | 27 | 28 | 29 | 32 | 38 => Trouble::Damaged,
            51 => Trouble::Older,
            60 => Trouble::NoSpace,
            9 => Trouble::Transfer,
            7 | 14 | 20 => Trouble::Write,
            15 | 16 | 47 | 56 => Trouble::Verify,
            5 | 63 => Trouble::PostInstall,
            6 | 17 | 44 | 45 => Trouble::Unsupported,
            _ => Trouble::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::Metadata;

    #[test]
    fn the_command_line_is_the_one_recovery_builds() {
        let update = Update {
            payload_offset: 2365,
            payload_size: 7_103_041_280,
            properties: "FILE_HASH=abc=\nFILE_SIZE=7103041280\n".into(),
            metadata: Metadata::default(),
        };
        assert_eq!(
            arguments("/sideload/package.zip", &update, 9),
            [
                "--payload=file:///sideload/package.zip",
                "--offset=2365",
                "--headers=FILE_HASH=abc=\nFILE_SIZE=7103041280\n",
                "--status_fd=9",
            ]
        );
    }

    #[test]
    fn status_lines_give_steps_and_errors() {
        assert_eq!(status("ui_print Step 1/2"), Some(Status::Step(1)));
        assert_eq!(status("ui_print Step 2/2"), Some(Status::Step(2)));
        assert_eq!(
            status("ui_print Error applying update: 51 (ErrorCode::kPayloadTimestampError)"),
            Some(Status::Error(51))
        );
        assert_eq!(status("progress 0.5 0"), None);
        assert_eq!(status("set_progress 1"), None);
    }

    #[test]
    fn the_log_names_partitions_and_the_one_being_read_back() {
        assert_eq!(
            log("[INFO:delta_performer.cc(267)] PartitionInfo new vendor_boot sha256: 3f8a size: 100663296"),
            Some(Log::Partition("vendor_boot".into()))
        );
        assert_eq!(
            log("[INFO:filesystem_verifier_action.cc(377)] Hashing partition 3 (odm) on device /dev/block/dm-12"),
            Some(Log::Hashing { index: 3, partition: "odm".into() })
        );
        assert_eq!(
            log("[INFO:dynamic_partition_control_android.cc(1349)] Will overwrite existing partitions. Slot B may be unbootable until update finishes!"),
            Some(Log::Overwriting)
        );
        assert_eq!(log("[INFO:delta_performer.cc(267)] PartitionInfo old odm sha256: 00 size: 4"), None);
        assert_eq!(log("[INFO:delta_performer.cc(108)] Completed 10/400 operations (2%)"), None);
    }

    #[test]
    fn error_codes_come_down_to_their_trouble() {
        assert_eq!(Trouble::of(26), Trouble::Signature);
        assert_eq!(Trouble::of(51), Trouble::Older);
        assert_eq!(Trouble::of(9), Trouble::Transfer);
        assert_eq!(Trouble::of(60), Trouble::NoSpace);
        assert_eq!(Trouble::of(1), Trouble::Other);
    }
}
