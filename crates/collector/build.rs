//! Gives the service a proper name in Task Manager.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    winresource::WindowsResource::new()
        .set("FileDescription", "NetSnitch usage recorder")
        .set("ProductName", "NetSnitch")
        .compile()
        .unwrap();
}
