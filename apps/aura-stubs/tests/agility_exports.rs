//! Phase 0 check: the Agility SDK data exports must be on each stub exe
//! after the engine split (Windows reads them from the main executable, not
//! from `aura_core.dll`).

use object::Object;

#[test]
fn every_stub_exports_both_agility_data_symbols() {
    for (var, bin) in [
        ("CARGO_BIN_EXE_aura", "aura.exe"),
        ("CARGO_BIN_EXE_vodka", "vodka.exe"),
        ("CARGO_BIN_EXE_larp", "larp.exe"),
    ] {
        let path = std::env::var(var).unwrap_or_else(|_| panic!("{var} is not set"));
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("reading {path}: {e}"));
        let file = object::File::parse(&*data).expect("a PE image");
        let exports: Vec<String> = file
            .exports()
            .expect("export table")
            .filter_map(|e| e.ok())
            .filter_map(|e| e.into_name().into_name())
            .map(|name| String::from_utf8_lossy(&name).into_owned())
            .collect();
        for symbol in ["D3D12SDKVersion", "D3D12SDKPath"] {
            assert!(
                exports.iter().any(|name| name == symbol),
                "{bin} must export {symbol}; exports: {exports:?}"
            );
        }
    }
}

#[test]
fn agility_path_points_to_the_d3d12_folder_beside_the_stub() {
    // The static is the C string Windows reads: `.\D3D12\` (as_bytes drops the NUL).
    let bytes = aura_agility::D3D12SDKPath.as_bytes();
    assert_eq!(bytes, b".\\D3D12\\");
}
