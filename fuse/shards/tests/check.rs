use fuse_shards::Shards;
use logbat_fuse::check_fuse;

#[test]
fn check_fuse_shards() {
    let dir = std::env::temp_dir().join(format!("fuse-shards-check-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    check_fuse::<Shards>(&dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
