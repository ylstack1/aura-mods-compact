//! `larp.exe`: LARP profile stub.

fn main() {
    aura_agility::choose();
    if let Err(error) = aura_core::cli_main(aura_mods::Profile::Larp) {
        eprintln!("Error: {error:#}");
        std::process::exit(1);
    }
}
