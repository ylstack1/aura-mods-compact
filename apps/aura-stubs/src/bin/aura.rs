//! `aura.exe`: the default launcher stub. The profile comes from this file
//! name (`AURA`) unless `[Mods] ModProfile` forces another one.

fn main() {
    aura_agility::choose();
    aura_stubs::launch("AURA");
}
