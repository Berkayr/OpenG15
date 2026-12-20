pub fn compile() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=../../packaging/windows/openg15.ico");
        println!("cargo:rerun-if-changed=../windows-icon.rc");
        let icons = std::fs::canonicalize("../../packaging/windows").expect("icon directory");
        embed_resource::compile(
            "../windows-icon.rc",
            embed_resource::ParamsIncludeDirs([icons]),
        )
        .manifest_required()
        .expect("embed OpenG15 icon");
    }
}
