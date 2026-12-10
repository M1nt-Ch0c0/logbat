use fuse_scan::ScanStore;
use logbat_fuse::check_fuse;

#[test]
fn check_scan_store() {
    let dir = std::env::temp_dir().join(format!("fuse-scan-check-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    check_fuse::<ScanStore>(&dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
