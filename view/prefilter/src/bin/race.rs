use logbat_view::{check_view, run_view_race};
use view_prefilter::Prefilter;

fn main() {
    if let Err(err) = check_view::<Prefilter>(&std::env::temp_dir()) {
        eprintln!("{err}");
        std::process::exit(1);
    }
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/race");
    if let Err(err) = run_view_race::<Prefilter>("prefilter", &dir) {
        eprintln!("{err}");
        std::process::exit(1);
    }
}
