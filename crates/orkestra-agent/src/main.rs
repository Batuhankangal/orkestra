//! orkestra-agent: Orkestra's own coding agent (MIMARI §15.4). Logic lives in the library.
fn main() {
    // Sürüm sorusu (kurulum denetimi) hiçbir şey başlatmadan cevaplanır.
    if std::env::args().nth(1).is_some_and(|a| a == "--version" || a == "-V") {
        println!("orkestra-agent {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let argv: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(orkestra_agent::cli::main(argv));
}
