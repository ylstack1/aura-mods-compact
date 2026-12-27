//! `aura.exe`: the default launcher stub. The profile comes from this file
//! name (`AURA`) unless `[Mods] ModProfile` forces another one.

fn main() {
    aura_agility::choose();
    if let Err(error) = aura_core::cli_main(aura_mods::Profile::Aura) {
        eprintln!("Error: {error:#}");
        std::process::exit(1);
    }
}
