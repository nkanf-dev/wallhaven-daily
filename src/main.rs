#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod config;
mod daemon;
mod engine;
mod ui;
mod win;
mod win_singleton;

use clap::{Parser, Subcommand};
use engine::Style;
use std::sync::Arc;

#[derive(Parser)]
#[command(name = "wallhaven-daily", about = "Daily Wallhaven wallpaper + GPUI instant preview + tray daemon")]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Run background tray daemon (hotkey + daily auto update + pool cache)
    Tray,
    /// Open large-image preview overlay immediately
    Preview,
    /// Open the GUI console
    Console,
    /// Fetch & apply today's daily wallpaper now (--force to bypass today's dedup)
    Update { #[arg(long)] force: bool, #[arg(long)] style: Option<String> },
    /// Apply one random wallpaper immediately from pool
    Next { #[arg(long)] style: Option<String> },
    /// Top up the local wallpaper cache pool
    Refill { #[arg(long, default_value_t = 16)] count: usize },
    /// Print status JSON to stdout (console-friendly CLI)
    Status,
    /// Enable or disable launch on Windows logon
    Autostart { #[arg(value_parser = ["on", "off"])] state: String },
    #[command(hide = true)]
    PreviewWindow,
    #[command(hide = true)]
    ConsoleWindow,
    /// Open GUI console (alias)
    Daemon { #[arg(long)] preview: bool, #[arg(long)] console: bool },
}

fn main() {
    let cli = Cli::parse();
    let cfg = config::load();

    match cli.cmd {
        Some(Commands::PreviewWindow) => {
            win_singleton::acquire_named_or_exit(r"Local\WallhavenDaily.PreviewChild.v1");
            let engine = Arc::new(engine::Engine::new(cfg));
            crate::ui::run_preview_child_window(engine);
        }
        Some(Commands::ConsoleWindow) => {
            win_singleton::acquire_named_or_exit(r"Local\WallhavenDaily.ConsoleChild.v1");
            let engine = Arc::new(engine::Engine::new(cfg));
            crate::ui::run_console_child_window(engine);
        }
        None | Some(Commands::Tray) => {
            if let Err(e) = daemon::run_daemon(false, false) {
                win::log_line(&format!("daemon fatal: {e:#}"));
            }
        }
        Some(Commands::Daemon { preview, console }) => {
            if let Err(e) = daemon::run_daemon(preview, console) {
                win::log_line(&format!("daemon fatal: {e:#}"));
            }
        }
        Some(Commands::Preview) => {
            let exe = std::env::current_exe().unwrap_or_else(|_| proj_exe_fallback());
            let _ = std::process::Command::new(exe).arg("preview-window").spawn();
        }
        Some(Commands::Console) => {
            let exe = std::env::current_exe().unwrap_or_else(|_| proj_exe_fallback());
            let _ = std::process::Command::new(exe).arg("console-window").spawn();
        }
        Some(Commands::Update { force, style }) => {
            // For console-friendly output, re-attach to parent console on Windows if available
            attach_console();
            let eng = engine::Engine::new(cfg);
            let st = style.as_deref().map(Style::from_str);
            match eng.daily_update(force, st) {
                Ok(m) => println!("OK: {m}"),
                Err(e) => { eprintln!("ERROR: {e:#}"); std::process::exit(1); }
            }
        }
        Some(Commands::Next { style }) => {
            if style.is_none() && win::send_to_running_daemon(1004) {
                return;
            }
            attach_console();
            let eng = engine::Engine::new(cfg);
            match eng.random_next(style.as_deref().map(Style::from_str)) {
                Ok(m) => println!("OK: {m}"),
                Err(e) => { eprintln!("ERROR: {e:#}"); std::process::exit(1); }
            }
        }
        Some(Commands::Refill { count }) => {
            attach_console();
            let eng = engine::Engine::new(cfg);
            match eng.refill_pool(count) {
                Ok(n) => println!("OK: downloaded {n} new wallpapers"),
                Err(e) => { eprintln!("ERROR: {e:#}"); std::process::exit(1); }
            }
        }
        Some(Commands::Status) => {
            attach_console();
            let eng = engine::Engine::new(cfg.clone());
            let hist = eng.load_history();
            let today = eng.today_str();
            let pool = eng.load_pool();
            let s = serde_json::json!({
                "data_dir": cfg.data_dir,
                "today": today,
                "updated_today": hist.iter().any(|h| h.date == today),
                "current_wallpaper": win::current_wallpaper(),
                "pool_size": pool.len(),
                "history_count": hist.len(),
                "auto_start": win::get_auto_start(),
                "daemon_running": daemon_running(),
                "hotkey": {"modifiers": format!("0x{:x}", cfg.hotkey.modifiers), "vk": format!("0x{:x}", cfg.hotkey.vk)},
            });
            println!("{}", serde_json::to_string_pretty(&s).unwrap());
        }
        Some(Commands::Autostart { state }) => {
            attach_console();
            let on = state == "on";
            let mut c = cfg;
            c.auto_start = on;
            let _ = config::save(&c);
            if let Ok(exe) = std::env::current_exe() {
                if let Err(e) = win::set_auto_start(on, &exe) {
                    eprintln!("ERROR: {e:#}");
                    std::process::exit(1);
                }
            }
            println!("autostart = {on}");
        }
    }
}

fn daemon_running() -> bool {
    cfg!(windows) && unsafe {
        let name: Vec<u16> = "Local\\WallhavenDaily.SingleInstance.v1".encode_utf16().chain(Some(0)).collect();
        let h = windows_sys::Win32::System::Threading::OpenMutexW(0x00100000, 0, name.as_ptr());
        if h.is_null() { false } else { windows_sys::Win32::Foundation::CloseHandle(h); true }
    }
}

#[cfg(target_os = "windows")]
fn attach_console() {
    unsafe { windows_sys::Win32::System::Console::AttachConsole(windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS); }
}
#[cfg(not(target_os = "windows"))]
fn attach_console() {}

fn proj_exe_fallback() -> std::path::PathBuf { std::path::PathBuf::from("wallhaven-daily.exe") }
