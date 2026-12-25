#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if let Err(error) = opakt_desktop_lib::run() {
        eprintln!("Opakt 启动失败：{error}");
        std::process::exit(1);
    }
}
