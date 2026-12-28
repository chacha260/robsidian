//! Windows の実行ファイルに、アイコンと版の情報を付ける。ほかの OS では何もしない。

fn main() {
    let icon = "../../packaging/robsidian.ico";
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={icon}");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let result = winresource::WindowsResource::new()
        .set_icon(icon)
        .set("ProductName", "Robsidian")
        .set("FileDescription", "Robsidian")
        .compile();
    if let Err(e) = result {
        // ほかの OS から型だけを確かめるときは、リソースを作る道具が無くてもよい
        if cfg!(windows) {
            panic!("アイコンを付けられません: {e}");
        }
        println!("cargo:warning=アイコンを付けられません: {e}");
    }
}
