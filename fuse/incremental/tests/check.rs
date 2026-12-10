use std::path::PathBuf;

use logbat_fuse::check_fuse;
use logbat_fuse_incremental::Store;

#[test]
fn check() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/check");
    check_fuse::<Store>(&dir).unwrap();
}
