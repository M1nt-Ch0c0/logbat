fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
    match logbat_regex::run_rex_race::<automata::AutomataRex>("automata", &dir) {
        Ok(score) => println!("score_ns={score}"),
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    }
}
