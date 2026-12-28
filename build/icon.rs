fn main() {
    let icon = match env!("CARGO_PKG_NAME") {
        "nexora-client" => "nexora.ico",
        "nexora-server" => "server.ico",
        _ => unreachable!(),
    };
    println!("cargo:rerun-if-changed=nexora.rc");
    println!("cargo:rerun-if-changed=../assets/{icon}");
    embed_resource::compile("nexora.rc", embed_resource::NONE)
        .manifest_required()
        .expect("embed icon");
}
