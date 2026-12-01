//! Keeps the history out of Time Machine: a copy that lands in a backup
//! outlives the retention and the "clear history" button.

use std::path::Path;

use objc2::rc::autoreleasepool;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSNumber, NSString, NSURL, NSURLIsExcludedFromBackupKey};

/// Marks `dir` (and so everything in it) as excluded from Time Machine.
/// The mark is stored on the folder itself, so it holds if the folder is
/// copied or the Mac restored; setting it again is harmless.
pub fn exclude_from_backups(dir: &Path) -> Result<(), String> {
    let path = dir
        .to_str()
        .ok_or_else(|| format!("{} is not valid UTF-8", dir.display()))?;
    autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(path), true);
        let yes = NSNumber::new_bool(true);
        let value: &AnyObject = &yes;
        // SAFETY: the key is a valid NSURL resource key, and it takes an
        // NSNumber holding a BOOL.
        unsafe { url.setResourceValue_forKey_error(Some(value), NSURLIsExcludedFromBackupKey) }
            .map_err(|err| err.localizedDescription().to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_is_excluded_from_time_machine() {
        let dir = std::env::temp_dir().join(format!("abajoue-backup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        exclude_from_backups(&dir).unwrap();

        let output = std::process::Command::new("tmutil")
            .arg("isexcluded")
            .arg(&dir)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let report = String::from_utf8_lossy(&output.stdout);
        assert!(report.contains("[Excluded]"), "tmutil said: {report}");
    }
}
