#![cfg(feature = "pack-zip")]
use greentic_sorla_pack::{
    SorlaGtpackOptions, agent_endpoint_contract_warnings, build_handoff_artifacts_from_yaml,
    build_sorla_gtpack, doctor_sorla_gtpack,
};
#[test]
fn graph_and_derived_yaml_compiles_and_packages_without_contract_warnings() {
    let yaml = include_str!("fixtures/derived-graph.sorla.yaml");
    let artifacts = build_handoff_artifacts_from_yaml(yaml).unwrap();
    assert!(agent_endpoint_contract_warnings(&artifacts.ir).is_empty());
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("sorla.yaml");
    std::fs::write(&input, yaml).unwrap();
    let out = std::env::var_os("DERIVED_PACK_OUT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| dir.path().join("graph.gtpack"));
    build_sorla_gtpack(&SorlaGtpackOptions {
        input_path: input,
        name: "derived-graph-example".into(),
        version: "0.1.0".into(),
        out_path: out.clone(),
    })
    .unwrap();
    doctor_sorla_gtpack(&out).unwrap();
    if let Some(path) = std::env::var_os("DERIVED_GATEWAY_OUT") {
        std::fs::write(path, &artifacts.agent_exports.agent_gateway_json).unwrap();
    }
}
